//! Sandboxed offline HTML Canvas surface hosted in the Right Stage.
//!
//! Renders host-owned canvases produced by agents (`canvas:agent:<id>`) and future daemon plugins
//! (`canvas:<plugin>:<id>`) inside an incognito, offline-CSP `WebView` with a bi-directional
//! `window.icebow` bridge and live Icebow theme CSS variables.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

#[cfg(test)]
use icebow_proto::prepare_canvas_html;
use icebow_proto::{
    CANVAS_INLINE_DEFAULT_HEIGHT, CANVAS_INLINE_MIN_HEIGHT, CANVAS_PRODUCER_AGENT, Call, Canvas, CanvasCsp,
    CanvasDisplay, CanvasMcpApp, CanvasScope, CanvasShareResult, SessionId, build_standalone_canvas_html,
    canvas_mobile_fit_script, clamp_canvas_height, parse_loopback_http_url, prepare_canvas_html_with_csp,
};
use nsh_base::theme;
use nsh_core::{
    color::Rgba,
    element::{Owner, create_root},
    prelude::*,
    webview::{DownloadDestination, WebDownload, WebDownloadPending, WebDownloadState},
};
use serde_json::{Value, json};

mod print;

use crate::{
    desk::Desk,
    host::{Host, downloads, off_thread},
    keybindings::{NavZone, focus_scope},
    stage::{Surface, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    timeline::CanvasCard,
    ui::{
        Corner, Icon, LineField, NavFocusable, STRONG, Size, Type, Variant, button, corner, icon, icon_text_button,
        label, mono, small_icon_button, small_icon_button_of, tool_button,
    },
};

/// Strict offline CSP: blocks external network requests, CDNs, frames, and plugins.
#[cfg(test)]
pub(crate) const OFFLINE_CSP: &str = icebow_proto::CANVAS_OFFLINE_CSP;

const COPIED_FLASH: Duration = Duration::from_millis(1600);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum ShareState {
    #[default]
    Idle,
    Publishing,
    Published(CanvasShareResult),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExportedSnapshot {
    path: PathBuf,
    file_name: String,
}

fn canvas_html_file_name(preferred: &str) -> String {
    let cleaned: String = preferred
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.');
    let stem = if cleaned.is_empty() {
        "Canvas"
    } else if let Some((stem, existing)) = cleaned.rsplit_once('.')
        && !stem.is_empty()
        && existing.len() <= 5
        && existing.chars().all(|c| c.is_ascii_alphanumeric())
    {
        stem
    } else {
        cleaned
    };
    format!("{stem}.html")
}

fn mime_extension(mime_type: Option<&str>) -> Option<&'static str> {
    let mime = mime_type?.split(';').next()?.trim().to_ascii_lowercase();
    match mime.as_str() {
        "application/pdf" => Some("pdf"),
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "image/svg+xml" => Some("svg"),
        "text/csv" => Some("csv"),
        "text/html" => Some("html"),
        "application/json" => Some("json"),
        "text/plain" => Some("txt"),
        _ => None,
    }
}

fn is_offline_download_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.is_empty()
        || trimmed
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("blob:") || prefix.eq_ignore_ascii_case("data:"))
}

fn sanitize_download_file_name(suggested: &str, mime_type: Option<&str>) -> String {
    let leaf = suggested.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = leaf
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.');
    if cleaned.is_empty() {
        return match mime_extension(mime_type) {
            Some(ext) => format!("canvas-export.{ext}"),
            None => "canvas-export".to_owned(),
        };
    }
    let has_ext = cleaned.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && !ext.is_empty() && ext.len() <= 6 && ext.chars().all(|c| c.is_ascii_alphanumeric())
    });
    if has_ext {
        cleaned.to_owned()
    } else if let Some(ext) = mime_extension(mime_type) {
        format!("{cleaned}.{ext}")
    } else {
        cleaned.to_owned()
    }
}

fn unique_file_name(folder: &Path, name: &str) -> String {
    if !folder.join(name).exists() {
        return name.to_owned();
    }
    let split = name.rsplit_once('.').filter(|(stem, ext)| {
        !stem.is_empty() && !ext.is_empty() && ext.len() <= 6 && ext.chars().all(|c| c.is_ascii_alphanumeric())
    });
    for n in 2..10_000 {
        let candidate = match split {
            Some((stem, ext)) => format!("{stem} {n}.{ext}"),
            None => format!("{name} {n}"),
        };
        if !folder.join(&candidate).exists() {
            return candidate;
        }
    }
    name.to_owned()
}

fn unique_html_file_name(folder: &Path, name: &str) -> String {
    unique_file_name(folder, name)
}

fn folder_name(file: &Path) -> String {
    file.parent()
        .and_then(|folder| folder.file_name())
        .map_or_else(|| "this device".to_owned(), |folder| folder.to_string_lossy().into_owned())
}

fn write_canvas_html(folder: &Path, preferred_name: &str, html: &str) -> Result<(PathBuf, String), String> {
    std::fs::create_dir_all(folder).map_err(|why| format!("Could not prepare downloads folder: {why}"))?;
    let file_name = unique_html_file_name(folder, &canvas_html_file_name(preferred_name));
    let place = folder.join(&file_name);
    std::fs::write(&place, html.as_bytes()).map_err(|why| format!("Could not save canvas HTML: {why}"))?;
    Ok((place, file_name))
}

/// Publishes a standalone snapshot of a Canvas to Cloudflare Drop via `icebowd`
/// (`cf deploy ./public --temporary-account`), invoking `on_done` on the UI thread when finished.
fn share_canvas(
    host: Host,
    scope: CanvasScope,
    producer: String,
    id: String,
    theme: Value,
    on_done: impl FnOnce(Result<CanvasShareResult, String>) + 'static,
) {
    let asker = host.asker();
    let call = Call::CanvasShare { session: scope.session_id().cloned(), producer, id, theme: Some(theme) };
    spawn(async move {
        let reply = off_thread(move || {
            let raw = asker.ask(call, Duration::from_secs(95))?;
            serde_json::from_value::<CanvasShareResult>(raw)
                .map_err(|why| format!("Unexpected response from host: {why}"))
        })
        .await;
        let outcome = match reply {
            Some(result) => result,
            None => Err("Publishing the canvas did not complete.".to_owned()),
        };
        on_done(outcome);
    });
}

/// Saves a standalone HTML snapshot of a Canvas to the local Downloads folder (or opens the
/// system share sheet on mobile). When `open_drop` is true, also reveals the file on desktop
/// and opens `https://www.cloudflare.com/drop/` so it can be dragged in directly.
fn export_canvas_html(
    host: Host,
    title: String,
    id: String,
    html: String,
    open_drop: bool,
    on_done: impl FnOnce(Result<(PathBuf, String), String>) + 'static,
) {
    let preferred_name = if !title.trim().is_empty() { title } else { id };
    let folder = downloads();
    spawn(async move {
        let saved = off_thread(move || write_canvas_html(&folder, &preferred_name, &html)).await;
        let outcome = match saved {
            Some(Ok((place, file_name))) => {
                if cfg!(any(target_os = "ios", target_os = "android")) {
                    let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(&place)).await;
                    if open_drop {
                        drop(open_url("https://www.cloudflare.com/drop/"));
                    }
                } else if open_drop {
                    drop(reveal_path(&place));
                    drop(open_url("https://www.cloudflare.com/drop/"));
                    host.say(format!("Saved {file_name} \u{2014} drag it onto Cloudflare Drop."));
                } else {
                    host.say(format!("Saved {file_name} to {}.", folder_name(&place)));
                }
                Ok((place, file_name))
            }
            Some(Err(why)) => {
                host.say(why.clone());
                Err(why)
            }
            None => {
                let msg = "Could not save canvas HTML.".to_owned();
                host.say(msg.clone());
                Err(msg)
            }
        };
        on_done(outcome);
    });
}

type PublishRunner = Rc<dyn Fn(Box<dyn FnOnce(Result<CanvasShareResult, String>)>)>;

struct ShareDrawerProps {
    owner: Owner,
    open: Signal<bool>,
    state: Signal<ShareState>,
    exported: Signal<Option<ExportedSnapshot>>,
    copied_url: Signal<bool>,
    copied_flash: Duration,
    is_plugin_canvas: bool,
    publish: PublishRunner,
    on_published: Rc<dyn Fn(&CanvasShareResult)>,
    export: Rc<dyn Fn(bool)>,
}

fn build_share_drawer(props: ShareDrawerProps) -> impl IntoElement {
    let ShareDrawerProps {
        owner,
        open,
        state,
        exported,
        copied_url,
        copied_flash,
        is_plugin_canvas,
        publish,
        on_published,
        export,
    } = props;

    // Run spawned publish/export/flash tasks under `owner` (the long-lived surface owner) rather
    // than the button listener's current owner: pressing Publish immediately switches `state` to
    // `Publishing` (disposing the previous `dynamic` branch) and closing the drawer disposes the
    // `when` branch, either of which would otherwise cancel the in-flight task and leave `state`
    // stuck on `Publishing`.
    let trigger_publish: Rc<dyn Fn()> = Rc::new(move || {
        if matches!(state.get_untracked(), ShareState::Publishing) {
            return;
        }
        state.set(ShareState::Publishing);
        copied_url.set(false);
        let publish = Rc::clone(&publish);
        let on_published = Rc::clone(&on_published);
        owner.run(move || {
            publish(Box::new(move |outcome| match outcome {
                Ok(shared) => {
                    on_published(&shared);
                    let _ = state.try_set(ShareState::Published(shared));
                    let _ = copied_url.try_set(true);
                    spawn(async move {
                        timer(copied_flash).await;
                        let _ = copied_url.try_set(false);
                    });
                }
                Err(why) => {
                    let _ = state.try_set(ShareState::Failed(why));
                }
            }));
        });
    });

    let trigger_export: Rc<dyn Fn(bool)> = Rc::new(move |open_drop: bool| {
        let export = Rc::clone(&export);
        owner.run(move || export(open_drop));
    });

    when(
        move || open.get(),
        move || {
            let publish_action = Rc::clone(&trigger_publish);
            let save_html_action = Rc::clone(&trigger_export);
            let open_drop_action = Rc::clone(&trigger_export);
            focus_scope(
                NavZone::Stage,
                move || open.get(),
                true,
                Some(Rc::new(move || {
                    open.set(false);
                    true
                })),
                move || {
                    let publish_action = Rc::clone(&publish_action);
                    let save_html_press = Rc::clone(&save_html_action);
                    let save_html_nav = Rc::clone(&save_html_action);
                    let open_drop_press = Rc::clone(&open_drop_action);
                    let open_drop_nav = Rc::clone(&open_drop_action);
                    view()
                        .w_full()
                        .px_3()
                        .py_2p5()
                        .gap_2()
                        .bg(|| theme().card)
                        .border_b_1()
                        .border_color(|| theme().border)
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    view()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .gap_0p5()
                                        .child(label("Share canvas", Type::Step).font_weight(STRONG))
                                        .child(
                                            label(
                                                "Publishes a standalone snapshot. Public to anyone with the link for 60 minutes.",
                                                Type::Meta,
                                            )
                                            .text_color(|| theme().muted_foreground),
                                        ),
                                )
                                .child(
                                    small_icon_button(Icon::Close, || "Close share panel".into())
                                        .on_press(move || open.set(false))
                                        .nav_focus_in_trap(0, 100, false, move || {
                                            open.set(false);
                                            true
                                        }),
                                ),
                        )
                        .child(when(
                            move || is_plugin_canvas,
                            || {
                                label(
                                    "Plugin canvas: live host actions are disabled in shared snapshots.",
                                    Type::Micro,
                                )
                                .text_color(|| theme().muted_foreground)
                            },
                        ))
                        .child(dynamic(move || {
                            let publish_now = Rc::clone(&publish_action);
                            let publish_nav = Rc::clone(&publish_action);
                            let retry_now = Rc::clone(&publish_action);
                            let retry_nav = Rc::clone(&publish_action);
                            let republish_now = Rc::clone(&publish_action);
                            let republish_nav = Rc::clone(&publish_action);
                            match state.get() {
                                ShareState::Idle => view()
                                    .gap_1()
                                    .child(
                                        view()
                                            .flex_row()
                                            .flex_wrap()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                icon_text_button(
                                                    Variant::Primary,
                                                    Size::Sm,
                                                    Icon::Globe,
                                                    "Publish temporary link",
                                                )
                                                .on_press(move || publish_now())
                                                .nav_focus_in_trap(1, 10, true, move || {
                                                    publish_nav();
                                                    true
                                                }),
                                            ),
                                    )
                                    .child(
                                        label(
                                            "Uses Cloudflare Drop via the cf CLI (auto-runs via bunx/npx if not installed).",
                                            Type::Micro,
                                        )
                                        .text_color(|| theme().muted_foreground),
                                    )
                                    .into_element(),
                                ShareState::Publishing => view()
                                    .gap_1()
                                    .child(
                                        view().flex_row().items_center().gap_2().child(
                                            icon_text_button(
                                                Variant::Primary,
                                                Size::Sm,
                                                Icon::Globe,
                                                "Publishing\u{2026}",
                                            )
                                            .disabled(|| true),
                                        ),
                                    )
                                    .child(
                                        label(
                                            "Uploading standalone snapshot. First publish may fetch the cf CLI.",
                                            Type::Micro,
                                        )
                                        .text_color(|| theme().muted_foreground),
                                    )
                                    .into_element(),
                                ShareState::Published(shared) => {
                                    let live_url = shared.url.clone();
                                    let copy_live = shared.url.clone();
                                    let copy_live_nav = shared.url.clone();
                                    let open_live = shared.url.clone();
                                    let open_live_nav = shared.url.clone();
                                    let claim = shared.claim_url.clone();
                                    let meta = if shared.runner.is_empty() {
                                        "Live for ~60 minutes".to_owned()
                                    } else {
                                        format!("Live for ~60 minutes \u{b7} via {}", shared.runner)
                                    };
                                    let claim_btn = claim.filter(|u| crate::ui::is_safe_http_url(u)).map(|claim_url| {
                                        let claim_nav = claim_url.clone();
                                        icon_text_button(
                                            Variant::Soft,
                                            Size::Xs,
                                            Icon::External,
                                            "Claim on Cloudflare",
                                        )
                                        .on_press(move || {
                                            if crate::ui::is_safe_http_url(&claim_url) {
                                                drop(open_url(claim_url.clone()));
                                            }
                                        })
                                        .nav_focus_in_trap(1, 30, false, move || {
                                            if crate::ui::is_safe_http_url(&claim_nav) {
                                                drop(open_url(claim_nav.clone()));
                                            }
                                            true
                                        })
                                    });
                                    view()
                                        .gap_1p5()
                                        .p_2()
                                        .rounded(|| corner(Corner::Small))
                                        .border_1()
                                        .border_color(|| theme().border)
                                        .bg(|| theme().muted.opacity(0.45))
                                        .child(
                                            mono(live_url, Type::Micro)
                                                .number_of_lines(1)
                                                .text_color(|| theme().foreground),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .flex_wrap()
                                                .items_center()
                                                .gap_1p5()
                                                .child(
                                                    icon_text_button(
                                                        Variant::Default,
                                                        Size::Xs,
                                                        if copied_url.get() { Icon::Check } else { Icon::Copy },
                                                        if copied_url.get() { "Copied" } else { "Copy link" },
                                                    )
                                                    .on_press(move || {
                                                        drop(set_clipboard_text(copy_live.clone()));
                                                        copied_url.set(true);
                                                        owner.run(move || {
                                                            spawn(async move {
                                                                timer(copied_flash).await;
                                                                let _ = copied_url.try_set(false);
                                                            });
                                                        });
                                                    })
                                                    .nav_focus_in_trap(1, 10, true, move || {
                                                        drop(set_clipboard_text(copy_live_nav.clone()));
                                                        copied_url.set(true);
                                                        owner.run(move || {
                                                            spawn(async move {
                                                                timer(copied_flash).await;
                                                                let _ = copied_url.try_set(false);
                                                            });
                                                        });
                                                        true
                                                    }),
                                                )
                                                .child(
                                                    icon_text_button(Variant::Default, Size::Xs, Icon::External, "Open")
                                                        .on_press(move || {
                                                            if crate::ui::is_safe_http_url(&open_live) {
                                                                drop(open_url(open_live.clone()));
                                                            }
                                                        })
                                                        .nav_focus_in_trap(1, 20, false, move || {
                                                            if crate::ui::is_safe_http_url(&open_live_nav) {
                                                                drop(open_url(open_live_nav.clone()));
                                                            }
                                                            true
                                                        }),
                                                )
                                                .child(claim_btn)
                                                .child(
                                                    small_icon_button(Icon::Refresh, || "Publish again".into())
                                                        .on_press(move || republish_now())
                                                        .nav_focus_in_trap(1, 40, false, move || {
                                                            republish_nav();
                                                            true
                                                        }),
                                                ),
                                        )
                                        .child(label(meta, Type::Micro).text_color(|| theme().muted_foreground))
                                        .into_element()
                                }
                                ShareState::Failed(why) => view()
                                    .gap_1p5()
                                    .p_2()
                                    .rounded(|| corner(Corner::Small))
                                    .border_1()
                                    .border_color(|| theme().destructive.opacity(0.35))
                                    .bg(|| theme().destructive.opacity(0.06))
                                    .child(label(why, Type::Meta).text_color(|| theme().destructive))
                                    .child(
                                        view().flex_row().items_center().gap_1p5().child(
                                            button(Variant::Default, Size::Xs, "Try again")
                                                .on_press(move || retry_now())
                                                .nav_focus_in_trap(1, 10, true, move || {
                                                    retry_nav();
                                                    true
                                                }),
                                        ),
                                    )
                                    .into_element(),
                            }
                        }))
                        .child(view().h(px(1.0)).w_full().bg(|| theme().border))
                        .child(
                            view()
                                .gap_1p5()
                                .child(
                                    view()
                                        .flex_row()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            icon_text_button(
                                                Variant::Default,
                                                Size::Sm,
                                                Icon::Download,
                                                "Export standalone HTML",
                                            )
                                            .on_press(move || save_html_press(false))
                                            .nav_focus_in_trap(2, 10, false, move || {
                                                save_html_nav(false);
                                                true
                                            }),
                                        )
                                        .child(
                                            icon_text_button(
                                                Variant::Soft,
                                                Size::Sm,
                                                Icon::External,
                                                "Export & open Cloudflare Drop",
                                            )
                                            .on_press(move || open_drop_press(true))
                                            .nav_focus_in_trap(2, 20, false, move || {
                                                open_drop_nav(true);
                                                true
                                            }),
                                        ),
                                )
                                .child(
                                    label(
                                        "No Cloudflare CLI or Node.js needed \u{2014} drag the exported HTML file onto cloudflare.com/drop.",
                                        Type::Micro,
                                    )
                                    .text_color(|| theme().muted_foreground),
                                )
                                .child(dynamic(move || {
                                    exported.get().map(|snap| {
                                        let reveal_target = snap.path.clone();
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                label(format!("Saved {}", snap.file_name), Type::Micro)
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .number_of_lines(1)
                                                    .text_color(|| theme().muted_foreground),
                                            )
                                            .child(when(is_desktop, move || {
                                                let reveal_target = reveal_target.clone();
                                                let reveal_nav = reveal_target.clone();
                                                button(Variant::Ghost, Size::Xs, "Show")
                                                    .on_press(move || {
                                                        drop(reveal_path(reveal_target.clone()));
                                                    })
                                                    .nav_focus_in_trap(3, 10, false, move || {
                                                        drop(reveal_path(reveal_nav.clone()));
                                                        true
                                                    })
                                            }))
                                    })
                                })),
                        )
                },
            )
        },
    )
}

fn hex_of(value: impl Into<Rgba>) -> String {
    let rgba: Rgba = value.into();
    let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(rgba.r), byte(rgba.g), byte(rgba.b))
}

fn current_theme_json() -> Value {
    let tokens = theme();
    let bg = Rgba::from(color(tokens.background));
    let dark = (0.2126 * bg.r + 0.7152 * bg.g + 0.0722 * bg.b) < 0.5;
    json!({
        "dark": dark,
        "bg": hex_of(bg),
        "fg": hex_of(color(tokens.foreground)),
        "card": hex_of(color(tokens.card)),
        "muted": hex_of(color(tokens.muted)),
        "mutedFg": hex_of(color(tokens.muted_foreground)),
        "accent": hex_of(color(tokens.primary)),
        "accentFg": hex_of(color(tokens.primary_foreground)),
        "border": hex_of(color(tokens.border)),
    })
}

/// Escapes a JSON value for safe embedding inside a `<script>` or JS evaluation call.
fn js_json(value: &Value) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "{}".to_owned())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Strips any author-supplied `<meta http-equiv>` tags and places Icebow's strict offline CSP,
/// viewport, and base reset styles at byte 0 inside `<head>` so neither HTML comments nor
/// pre-`<head>` elements can precede or neutralize the CSP.
#[cfg(test)]
pub(crate) fn prepare_html(raw_html: &str) -> String {
    prepare_canvas_html(raw_html, "")
}

/// Prepares HTML like [`prepare_html`] and injects a `<head>` bootstrap call that seeds
/// `window.icebow.state` and `window.icebow.theme` with the latest values before any author
/// scripts run, so HTML patches and manual reloads never revert to mount-time values.
#[cfg(test)]
pub(crate) fn prepare_html_with_context(raw_html: &str, state: &Value, theme: &Value) -> String {
    prepare_html_with_context_and_csp(raw_html, state, theme, None)
}

/// Like [`prepare_html_with_context`], applying validated MCP App CSP domain allowlists when
/// present (or Icebow's strict offline CSP when `csp` is `None`).
pub(crate) fn prepare_html_with_context_and_csp(
    raw_html: &str,
    state: &Value,
    theme: &Value,
    csp: Option<&CanvasCsp>,
) -> String {
    let bootstrap =
        format!("<script>window.__icebowInit&&window.__icebowInit({},{});</script>", js_json(state), js_json(theme));
    prepare_canvas_html_with_csp(raw_html, &bootstrap, csp)
}

/// Formats an MCP App `"ui/message"` payload into an attributed composer [`icebow_proto::Quote`]
/// so the person reviews and submits it rather than letting third-party HTML silently run turns.
fn format_mcp_app_message_quote(app_name: &str, text: &str) -> Option<icebow_proto::Quote> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let label = app_name.trim();
    if label.is_empty() {
        Some(icebow_proto::Quote::from(trimmed))
    } else {
        Some(icebow_proto::Quote::from(format!("[App `{label}`]: {trimmed}").as_str()))
    }
}

/// Opens a validated external or loopback URL requested by an MCP App (`ui/open-link` or header
/// "Open in browser" action). Loopback URLs on paired remote hosts tunnel through Preview so they
/// still work from phones and remote computers.
fn open_canvas_external_link(desk: Desk, host: Host, session: Option<SessionId>, url: &str) {
    let trimmed = url.trim();
    if !crate::ui::is_safe_http_url(trimmed) {
        return;
    }
    if parse_loopback_http_url(trimmed).is_some() && host.elsewhere() {
        crate::screens::preview::open_host_localhost_url(Some(desk), host, session, trimmed);
    } else {
        drop(open_url(trimmed.to_owned()));
    }
}

fn clamp_inline_card_height(height: u32) -> u32 {
    let cap = if is_desktop() { 560 } else { 440 };
    clamp_canvas_height(height).clamp(CANVAS_INLINE_MIN_HEIGHT, cap)
}

/// Formats a host-scoped Canvas `"send"` event payload into an attributed composer [`icebow_proto::Quote`]
/// so the user explicitly reviews and approves sending it rather than silently dispatching `Call::Send`.
fn format_canvas_send_quote(canvas_id: &str, payload: &Value) -> Option<icebow_proto::Quote> {
    let body = match payload {
        Value::Null => return None,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.to_owned()
        }
        other => other.to_string(),
    };
    Some(icebow_proto::Quote::from(format!("[Canvas `{canvas_id}`]: {body}").as_str()))
}

/// Builds the pre-content JS shim exposing `window.icebow` and applying Icebow's theme tokens.
#[cfg(test)]
pub(crate) fn bridge_script(initial_state: &Value, initial_theme: &Value) -> String {
    bridge_script_with_options(
        initial_state,
        initial_theme,
        print::INTERCEPT_WINDOW_PRINT,
        cfg!(any(target_os = "ios", target_os = "android")),
    )
}

#[cfg(test)]
pub(crate) fn bridge_script_with_print(initial_state: &Value, initial_theme: &Value, intercept_print: bool) -> String {
    bridge_script_with_options(initial_state, initial_theme, intercept_print, false)
}

#[cfg(test)]
pub(crate) fn bridge_script_with_options(
    initial_state: &Value,
    initial_theme: &Value,
    intercept_print: bool,
    mobile_fit: bool,
) -> String {
    bridge_script_full(initial_state, initial_theme, intercept_print, mobile_fit, None, "fullscreen", false)
}

pub(crate) fn bridge_script_full(
    initial_state: &Value,
    initial_theme: &Value,
    intercept_print: bool,
    mobile_fit: bool,
    mcp_app: Option<&CanvasMcpApp>,
    display_mode: &str,
    report_height: bool,
) -> String {
    let state_js = js_json(initial_state);
    let theme_js = js_json(initial_theme);
    let fit_js = if mobile_fit { canvas_mobile_fit_script(true) } else { String::new() };
    let platform_str = if is_desktop() { "desktop" } else { "mobile" };
    let host_version = env!("CARGO_PKG_VERSION");
    let resize_js = if report_height {
        r#"
  let lastReportedHeight = 0;
  let explicitHeightActive = false;
  let resizeRaf = 0;
  function reportInlineHeight(h, explicit) {
    if (!post || !Number.isFinite(h) || h <= 0) return;
    if (explicit) explicitHeightActive = true;
    const rounded = Math.ceil(h);
    if (Math.abs(rounded - lastReportedHeight) < 4) return;
    lastReportedHeight = rounded;
    post(JSON.stringify({ type: 'resize', height: rounded }));
  }
  function measureNaturalHeight() {
    const body = document.body;
    if (!body) return 0;
    const bs = window.getComputedStyle(body);
    const padBottom = parseFloat(bs.paddingBottom) || 0;
    let maxBottom = 0;
    const children = body.children;
    for (let i = 0; i < children.length; i += 1) {
      const el = children[i];
      const tag = el.tagName;
      if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'TEMPLATE') continue;
      const cs = window.getComputedStyle(el);
      if (cs.display === 'none' || cs.visibility === 'hidden' || cs.position === 'fixed') continue;
      const r = el.getBoundingClientRect();
      if (r.height > 0 && r.bottom > maxBottom) maxBottom = r.bottom;
    }
    const fromChildren = maxBottom > 0 ? Math.ceil(maxBottom + padBottom) : 0;
    const scrollH = Math.ceil(body.scrollHeight || 0);
    const vwH = window.innerHeight || 0;
    if (scrollH > vwH + 2) return scrollH;
    return fromChildren > 0 ? fromChildren : scrollH;
  }
  function scheduleHeightProbe() {
    if (explicitHeightActive || resizeRaf) return;
    const run = () => {
      resizeRaf = 0;
      if (explicitHeightActive) return;
      const h = measureNaturalHeight();
      if (h > 0) reportInlineHeight(h, false);
    };
    resizeRaf = (typeof requestAnimationFrame === 'function') ? requestAnimationFrame(run) : setTimeout(run, 32);
  }
  function bindHeightObservers() {
    if (!document.body) return;
    if (typeof ResizeObserver === 'function') {
      const ro = new ResizeObserver(() => scheduleHeightProbe());
      ro.observe(document.body);
    }
    if (typeof MutationObserver === 'function') {
      const mo = new MutationObserver(() => scheduleHeightProbe());
      mo.observe(document.body, { childList: true, subtree: true, attributes: true });
    }
    scheduleHeightProbe();
  }
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', bindHeightObservers, { once: true });
  } else {
    bindHeightObservers();
  }
  window.addEventListener('load', () => setTimeout(scheduleHeightProbe, 50), { once: true });"#
    } else {
        "  function reportInlineHeight() {}"
    };
    let mcp_js = if let Some(app) = mcp_app {
        let meta = json!({
            "appName": app.app_name,
            "toolName": app.tool_name,
            "toolInput": app.tool_input,
            "toolResult": app.tool_result,
            "displayMode": display_mode,
            "platform": platform_str,
            "hostVersion": host_version,
            "maxHeight": if is_desktop() { 560 } else { 440 },
        });
        let meta_js = js_json(&meta);
        format!(
            r#"
  const mcpMeta = {meta_js};
  let mcpInitialized = false;
  let mcpDelivered = false;
  let mcpCurrentMode = mcpMeta.displayMode || 'inline';
  function mcpThemeVars(t) {{
    if (!t || typeof t !== 'object') return {{}};
    return {{
      '--color-background-primary': t.bg || '',
      '--color-background-secondary': t.card || '',
      '--color-background-tertiary': t.muted || '',
      '--color-text-primary': t.fg || '',
      '--color-text-secondary': t.mutedFg || '',
      '--color-border-primary': t.border || '',
      '--color-accent-primary': t.accent || '',
      '--icebow-bg': t.bg || '',
      '--icebow-fg': t.fg || '',
      '--icebow-card': t.card || '',
      '--icebow-muted': t.muted || '',
      '--icebow-muted-fg': t.mutedFg || '',
      '--icebow-accent': t.accent || '',
      '--icebow-accent-fg': t.accentFg || '',
      '--icebow-border': t.border || '',
    }};
  }}
  function buildMcpHostContext() {{
    const t = icebow.theme || {{}};
    const ctx = {{
      theme: t.dark ? 'dark' : 'light',
      displayMode: mcpCurrentMode,
      availableDisplayModes: ['inline', 'fullscreen'],
      platform: mcpMeta.platform || 'desktop',
      styles: {{ variables: mcpThemeVars(t) }},
    }};
    if (mcpCurrentMode === 'inline' && mcpMeta.maxHeight) {{
      ctx.containerDimensions = {{ maxHeight: mcpMeta.maxHeight }};
    }}
    return ctx;
  }}
  function sendToMcpGuest(msg) {{
    try {{
      window.dispatchEvent(new MessageEvent('message', {{
        data: msg,
        origin: window.location.origin || 'null',
        source: window,
      }}));
    }} catch (e) {{
      console.error('[Icebow MCP App] message dispatch failed:', e);
    }}
  }}
  function extractContentText(content) {{
    if (typeof content === 'string') return content;
    if (Array.isArray(content)) {{
      return content
        .map((c) => (c && typeof c === 'object' && typeof c.text === 'string' ? c.text : ''))
        .filter(Boolean)
        .join('\n');
    }}
    if (content && typeof content === 'object' && typeof content.text === 'string') return content.text;
    return '';
  }}
  function notifyMcpHostContext() {{
    if (!mcpInitialized) return;
    sendToMcpGuest({{
      jsonrpc: '2.0',
      method: 'ui/notifications/host-context-changed',
      params: buildMcpHostContext(),
    }});
  }}
  function handleMcpGuestMessage(msg) {{
    const method = msg.method;
    const id = msg.id;
    const params = msg.params && typeof msg.params === 'object' ? msg.params : {{}};
    const replyOk = (result) => {{
      if (id !== undefined && id !== null) {{
        setTimeout(() => sendToMcpGuest({{ jsonrpc: '2.0', id, result }}), 0);
      }}
    }};
    const replyErr = (code, message) => {{
      if (id !== undefined && id !== null) {{
        setTimeout(() => sendToMcpGuest({{ jsonrpc: '2.0', id, error: {{ code, message: String(message || 'Error') }} }}), 0);
      }}
    }};
    if (method === 'ui/initialize') {{
      replyOk({{
        protocolVersion: '2026-01-26',
        hostInfo: {{ name: 'Icebow', version: mcpMeta.hostVersion || '0.1.0' }},
        hostCapabilities: {{
          openLinks: {{}},
          serverTools: {{}},
          serverResources: {{}},
          message: {{ text: {{}} }},
          updateModelContext: {{ text: {{}} }},
          logging: {{}},
        }},
        hostContext: buildMcpHostContext(),
      }});
      return;
    }}
    if (method === 'ui/notifications/initialized') {{
      mcpInitialized = true;
      if (!mcpDelivered) {{
        mcpDelivered = true;
        setTimeout(() => {{
          sendToMcpGuest({{
            jsonrpc: '2.0',
            method: 'ui/notifications/tool-input',
            params: {{ arguments: (mcpMeta.toolInput && typeof mcpMeta.toolInput === 'object') ? mcpMeta.toolInput : {{}} }},
          }});
          if (mcpMeta.toolResult !== undefined && mcpMeta.toolResult !== null) {{
            sendToMcpGuest({{
              jsonrpc: '2.0',
              method: 'ui/notifications/tool-result',
              params: mcpMeta.toolResult,
            }});
          }}
        }}, 0);
      }}
      return;
    }}
    if (method === 'ui/notifications/size-changed') {{
      const h = Number(params.height);
      if (Number.isFinite(h) && h > 0) reportInlineHeight(h, true);
      return;
    }}
    if (method === 'ui/open-link') {{
      const url = typeof params.url === 'string' ? params.url.trim() : '';
      if (!/^https?:\/\//i.test(url)) {{
        replyErr(-32602, 'Invalid link URL');
        return;
      }}
      if (post) post(JSON.stringify({{ type: 'open_link', url }}));
      replyOk({{}});
      return;
    }}
    if (method === 'ui/message') {{
      const text = extractContentText(params.content);
      if (post && text.trim()) {{
        post(JSON.stringify({{ type: 'mcp_message', role: params.role || 'user', text }}));
      }}
      replyOk({{}});
      return;
    }}
    if (method === 'ui/update-model-context') {{
      const text = extractContentText(params.content);
      if (post) {{
        post(JSON.stringify({{ type: 'event', action: 'mcp_context', payload: {{ text, structuredContent: params.structuredContent || null }} }}));
      }}
      replyOk({{}});
      return;
    }}
    if (method === 'ui/request-display-mode') {{
      const requested = typeof params.mode === 'string' ? params.mode : 'inline';
      const next = requested === 'inline' ? 'inline' : 'fullscreen';
      mcpCurrentMode = next;
      if (post) post(JSON.stringify({{ type: 'display_mode', mode: next }}));
      replyOk({{ mode: next }});
      notifyMcpHostContext();
      return;
    }}
    if (method === 'tools/call' || method === 'resources/read') {{
      icebow.call(method, params)
        .then((res) => replyOk(res))
        .catch((err) => replyErr(-32000, err && err.message ? err.message : String(err)));
      return;
    }}
    if (method === 'ping') {{
      replyOk({{}});
      return;
    }}
    if (method === 'notifications/message') {{
      return;
    }}
    if (id !== undefined && id !== null) {{
      replyErr(-32601, 'Method not supported: ' + String(method || ''));
    }}
  }}
  const origPostMessage = typeof window.postMessage === 'function' ? window.postMessage.bind(window) : null;
  try {{
    window.postMessage = function(msg, targetOrigin, transfer) {{
      if (msg && typeof msg === 'object' && msg.jsonrpc === '2.0' && typeof msg.method === 'string') {{
        handleMcpGuestMessage(msg);
        return;
      }}
      if (origPostMessage) {{
        return transfer !== undefined ? origPostMessage(msg, targetOrigin, transfer) : origPostMessage(msg, targetOrigin);
      }}
    }};
  }} catch (_) {{}}"#
        )
    } else {
        "  function notifyMcpHostContext() {}".to_owned()
    };
    let print_js = if intercept_print {
        r#"
  let nextPrintId = 0;
  const printTokens = new Set();
  window.__icebowTakePrintToken = function(expected) {
    if (typeof expected === 'string' && printTokens.delete(expected)) {
      return 'match';
    }
    return '';
  };
  window.print = function() {
    try { window.dispatchEvent(new Event('beforeprint')); } catch (_) {}
    if (!post) return;
    const token = 'p' + (++nextPrintId) + '_' + Math.random().toString(36).slice(2, 12);
    if (printTokens.size >= 8) {
      const oldest = printTokens.values().next().value;
      if (oldest !== undefined) printTokens.delete(oldest);
    }
    printTokens.add(token);
    post(JSON.stringify({
      type: 'print',
      token,
      title: (document && typeof document.title === 'string') ? document.title : '',
    }));
  };"#
    } else {
        ""
    };
    format!(
        r#"(function() {{
  const post = window.nsh && typeof window.nsh.postMessage === 'function'
    ? window.nsh.postMessage.bind(window.nsh)
    : null;
  try {{
    Object.defineProperty(window, 'nsh', {{ value: undefined, configurable: false, writable: false }});
  }} catch (_) {{
    try {{ delete window.nsh; window.nsh = undefined; }} catch (_) {{}}
  }}
  for (const rtc of ['RTCPeerConnection', 'webkitRTCPeerConnection', 'mozRTCPeerConnection']) {{
    try {{
      Object.defineProperty(window, rtc, {{ value: undefined, configurable: false, writable: false }});
    }} catch (_) {{
      try {{ window[rtc] = undefined; }} catch (_) {{}}
    }}
  }}
  const stateListeners = new Set();
  const themeListeners = new Set();
  let nextCallId = 0;
  const pendingCalls = new Map();
  function applyThemeVars(t) {{
    if (!t || typeof t !== 'object') return;
    const root = document.documentElement;
    if (!root) return;
    root.style.setProperty('--icebow-bg', t.bg || '');
    root.style.setProperty('--icebow-fg', t.fg || '');
    root.style.setProperty('--icebow-card', t.card || '');
    root.style.setProperty('--icebow-muted', t.muted || '');
    root.style.setProperty('--icebow-muted-fg', t.mutedFg || '');
    root.style.setProperty('--icebow-accent', t.accent || '');
    root.style.setProperty('--icebow-accent-fg', t.accentFg || '');
    root.style.setProperty('--icebow-border', t.border || '');
    root.style.setProperty('--color-background-primary', t.bg || '');
    root.style.setProperty('--color-background-secondary', t.card || '');
    root.style.setProperty('--color-background-tertiary', t.muted || '');
    root.style.setProperty('--color-text-primary', t.fg || '');
    root.style.setProperty('--color-text-secondary', t.mutedFg || '');
    root.style.setProperty('--color-border-primary', t.border || '');
    root.style.setProperty('--color-accent-primary', t.accent || '');
    root.style.colorScheme = t.dark ? 'dark' : 'light';
  }}
  function merge(base, patch) {{
    if (!patch || typeof patch !== 'object' || Array.isArray(patch)) return patch;
    const out = (base && typeof base === 'object' && !Array.isArray(base)) ? Object.assign({{}}, base) : {{}};
    for (const k of Object.keys(patch)) {{
      if (k === '__proto__' || k === 'constructor' || k === 'prototype') continue;
      if (patch[k] === null) delete out[k];
      else out[k] = merge(Object.prototype.hasOwnProperty.call(out, k) ? out[k] : undefined, patch[k]);
    }}
    return out;
  }}
  const icebow = {{
    state: {state_js},
    theme: {theme_js},
    onState(fn) {{
      if (typeof fn === 'function') stateListeners.add(fn);
      return () => stateListeners.delete(fn);
    }},
    onTheme(fn) {{
      if (typeof fn === 'function') themeListeners.add(fn);
      return () => themeListeners.delete(fn);
    }},
    emit(action, payload) {{
      if (post) {{
        post(JSON.stringify({{ type: 'event', action: String(action || ''), payload: payload === undefined ? null : payload }}));
      }}
    }},
    setState(patch) {{
      icebow.state = merge(icebow.state, patch);
      if (post) {{
        post(JSON.stringify({{ type: 'state', patch: patch === undefined ? null : patch }}));
      }}
    }},
    call(method, params) {{
      return new Promise((resolve, reject) => {{
        if (!post) {{
          reject(new Error('Icebow bridge is unavailable'));
          return;
        }}
        const callId = 'c' + (++nextCallId);
        const timer = setTimeout(() => {{
          if (pendingCalls.delete(callId)) {{
            reject(new Error('Plugin call timed out: ' + String(method || '')));
          }}
        }}, 30000);
        pendingCalls.set(callId, {{ resolve, reject, timer }});
        post(JSON.stringify({{
          type: 'call',
          callId,
          method: String(method || ''),
          params: params === undefined ? null : params,
        }}));
      }});
    }},
  }};
  window.icebow = icebow;
  window.__icebowResolveCall = function(callId, ok, payload) {{
    const entry = pendingCalls.get(callId);
    if (!entry) return;
    pendingCalls.delete(callId);
    clearTimeout(entry.timer);
    if (ok) entry.resolve(payload);
    else entry.reject(new Error(typeof payload === 'string' ? payload : JSON.stringify(payload)));
  }};
  window.__icebowInit = function(nextState, nextTheme) {{
    if (nextState !== undefined) icebow.state = nextState;
    if (nextTheme && typeof nextTheme === 'object') {{
      icebow.theme = nextTheme;
      applyThemeVars(nextTheme);
    }}
  }};
  window.__icebowApplyState = function(next) {{
    icebow.state = next;
    stateListeners.forEach((fn) => {{ try {{ fn(next); }} catch (e) {{ console.error(e); }} }});
    if (window.__icebowRefit) window.__icebowRefit();
  }};
  window.__icebowApplyTheme = function(next) {{
    icebow.theme = next;
    applyThemeVars(next);
    themeListeners.forEach((fn) => {{ try {{ fn(next); }} catch (e) {{ console.error(e); }} }});
    notifyMcpHostContext();
    if (window.__icebowRefit) window.__icebowRefit();
  }};{print_js}{resize_js}{mcp_js}
  applyThemeVars(icebow.theme);
  document.addEventListener('DOMContentLoaded', () => applyThemeVars(icebow.theme), {{ once: true }});
}})();{fit_js}"#
    )
}

struct CanvasWebViewOpts {
    desk: Desk,
    host: Host,
    scope: CanvasScope,
    producer: String,
    id: String,
    reload_nonce: Signal<u64>,
    error_msg: Signal<Option<String>>,
    field: LineField,
    inline_height: Option<Signal<u32>>,
    stage_active: Option<Memo<bool>>,
}

/// Mounts the sandboxed Canvas / MCP App OS `WebView` with unified `window.icebow` and
/// `io.modelcontextprotocol/ui` JSON-RPC bridging, live state/theme push, print interception,
/// and download validation. Shared between Right Stage [`CanvasSurface`] and inline timeline cards.
fn mount_canvas_webview(opts: CanvasWebViewOpts) -> impl IntoElement {
    let CanvasWebViewOpts {
        desk,
        host,
        scope,
        producer,
        id,
        reload_nonce,
        error_msg,
        field,
        inline_height,
        stage_active,
    } = opts;
    let web_ref = element_ref();
    let is_inline = inline_height.is_some();
    let display_mode = if is_inline { "inline" } else { "fullscreen" };

    let initial_canvas = host.canvas(&scope, &producer, &id);
    let initial_state = initial_canvas.as_ref().map(|c| c.state.clone()).unwrap_or_else(|| json!({}));
    let initial_mcp = initial_canvas.as_ref().and_then(|c| c.mcp_app.clone());
    let initial_theme = current_theme_json();
    let initial_shim = bridge_script_full(
        &initial_state,
        &initial_theme,
        print::INTERCEPT_WINDOW_PRINT,
        !is_desktop(),
        initial_mcp.as_ref(),
        display_mode,
        is_inline,
    );
    let bootstrapped = stored(RefCell::new((initial_state.clone(), initial_theme.clone())));

    // Memoize prepared HTML so state-only and theme-only updates do NOT reload the WebView.
    // When HTML does change (patch/replace/reload), read the latest state, theme, and CSP untracked
    // so the reloaded document initializes with current values rather than mount-time ones.
    let html_scope = scope.clone();
    let html_producer = producer.clone();
    let html_id = id.clone();
    let raw_html = computed(move || {
        let nonce = reload_nonce.get();
        let mut html = host.canvas(&html_scope, &html_producer, &html_id).map(|c| c.html).unwrap_or_default();
        if nonce > 0 {
            html.push_str(&format!("\n<!-- reload:{nonce} -->"));
        }
        html
    });
    let prep_scope = scope.clone();
    let prep_producer = producer.clone();
    let prep_id = id.clone();
    let prepared_html = computed(move || {
        let html = raw_html.get();
        untracked(|| {
            let canvas = host.canvas(&prep_scope, &prep_producer, &prep_id);
            let state = canvas.as_ref().map(|c| c.state.clone()).unwrap_or_else(|| json!({}));
            let csp = canvas.as_ref().and_then(|c| c.mcp_app.as_ref()).and_then(|m| m.csp.clone());
            let theme = current_theme_json();
            bootstrapped.with(|cell| {
                *cell.borrow_mut() = (state.clone(), theme.clone());
            });
            prepare_html_with_context_and_csp(&html, &state, &theme, csp.as_ref())
        })
    });

    // Push live state updates into the running WebView without reloading it.
    let state_scope = scope.clone();
    let state_producer = producer.clone();
    let state_id = id.clone();
    let last_state = stored(RefCell::new(initial_state));
    effect(move || {
        let Some(canvas) = host.canvas(&state_scope, &state_producer, &state_id) else {
            return;
        };
        let changed = last_state.with(|cell| {
            let mut prev = cell.borrow_mut();
            if *prev == canvas.state {
                false
            } else {
                *prev = canvas.state.clone();
                true
            }
        });
        if changed {
            let js = format!("window.__icebowApplyState && window.__icebowApplyState({});", js_json(&canvas.state));
            web_ref.inject_java_script(js);
        }
    });

    // Push live theme updates on light/dark switch without reloading the WebView.
    let last_theme = stored(RefCell::new(initial_theme));
    effect(move || {
        let next = current_theme_json();
        let changed = last_theme.with(|cell| {
            let mut prev = cell.borrow_mut();
            if *prev == next {
                false
            } else {
                *prev = next.clone();
                true
            }
        });
        if changed {
            let js = format!("window.__icebowApplyTheme && window.__icebowApplyTheme({});", js_json(&next));
            web_ref.inject_java_script(js);
        }
    });

    // Re-fit responsive mobile scaling whenever a keep-alive Stage Canvas becomes active again.
    if !is_desktop()
        && let Some(active_sig) = stage_active
    {
        let was_active = stored(RefCell::new(untracked(|| active_sig.get())));
        effect(move || {
            let active = active_sig.get();
            let prev = was_active.with(|cell| {
                let mut slot = cell.borrow_mut();
                let prev = *slot;
                *slot = active;
                prev
            });
            if active && !prev {
                web_ref.inject_java_script("window.__icebowRefit && window.__icebowRefit();".to_owned());
            }
        });
    }

    // Route host plugin RPC responses back to pending `window.icebow.call(...)` and MCP App RPC promises.
    let reply_scope = scope.clone();
    let reply_producer = producer.clone();
    let reply_id = id.clone();
    let last_answer_seq = stored(RefCell::new(untracked(|| host.plugin_answers().last().map_or(0, |item| item.seq))));
    effect(move || {
        let answers = host.plugin_answers();
        let seen = last_answer_seq.with(|cell| *cell.borrow());
        let mut newest = seen;
        for entry in answers.iter().filter(|e| e.seq > seen) {
            newest = newest.max(entry.seq);
            if entry.scope == reply_scope && entry.plugin == reply_producer && entry.canvas == reply_id {
                let call_id_js = js_json(&Value::String(entry.call_id.clone()));
                let js = match &entry.result {
                    Ok(val) => format!(
                        "window.__icebowResolveCall && window.__icebowResolveCall({call_id_js}, true, {});",
                        js_json(val)
                    ),
                    Err(why) => format!(
                        "window.__icebowResolveCall && window.__icebowResolveCall({call_id_js}, false, {});",
                        js_json(&Value::String(why.clone()))
                    ),
                };
                web_ref.inject_java_script(js);
            }
        }
        if newest > seen {
            last_answer_seq.with(|cell| *cell.borrow_mut() = newest);
        }
    });

    let load_scope = scope.clone();
    let load_producer = producer.clone();
    let load_id = id.clone();
    let msg_scope = scope.clone();
    let msg_producer = producer.clone();
    let msg_id = id.clone();

    web_view("")
        .element_ref(&web_ref)
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .w_full()
        .incognito(true)
        .zoomable(!is_desktop() && !is_inline)
        .allow_navigation::<&str>([])
        .injected_java_script_before_content(initial_shim)
        .html(move || prepared_html.get(), None)
        .on_load(move |_: &WebNavigation| {
            error_msg.set(None);
            untracked(|| {
                let (boot_state, boot_theme) = bootstrapped.with(|cell| cell.borrow().clone());
                if let Some(canvas) = host.canvas(&load_scope, &load_producer, &load_id)
                    && canvas.state != boot_state
                {
                    last_state.with(|cell| *cell.borrow_mut() = canvas.state.clone());
                    let js =
                        format!("window.__icebowApplyState && window.__icebowApplyState({});", js_json(&canvas.state));
                    web_ref.inject_java_script(js);
                }
                let cur_theme = current_theme_json();
                if cur_theme != boot_theme {
                    last_theme.with(|cell| *cell.borrow_mut() = cur_theme.clone());
                    let js =
                        format!("window.__icebowApplyTheme && window.__icebowApplyTheme({});", js_json(&cur_theme));
                    web_ref.inject_java_script(js);
                }
                if !is_desktop() {
                    web_ref.inject_java_script("window.__icebowRefit && window.__icebowRefit();".to_owned());
                }
            });
        })
        .on_unavailable(move |msg: &str| {
            error_msg.set(Some(format!("WebView unavailable: {msg}")));
        })
        .on_process_terminated(move |msg: &str| {
            error_msg.set(Some(format!("Canvas process ended: {msg}")));
        })
        .on_message(move |raw: &str| {
            let Ok(parsed) = serde_json::from_str::<Value>(raw) else { return };
            let session = msg_scope.session_id().cloned();
            match parsed["type"].as_str() {
                Some("resize") => {
                    if let Some(height_sig) = inline_height
                        && let Some(raw_h) = parsed["height"].as_u64()
                    {
                        let clamped = clamp_inline_card_height(raw_h.min(u32::MAX as u64) as u32);
                        if height_sig.get_untracked() != clamped {
                            height_sig.set(clamped);
                        }
                    }
                }
                Some("open_link") => {
                    if let Some(url) = parsed["url"].as_str() {
                        open_canvas_external_link(desk, host, session, url);
                    }
                }
                Some("mcp_message") => {
                    let text = parsed["text"].as_str().unwrap_or_default();
                    let app_name = untracked(|| {
                        host.canvas(&msg_scope, &msg_producer, &msg_id)
                            .and_then(|c| c.mcp_app)
                            .map(|m| m.app_name)
                            .unwrap_or_else(|| msg_producer.clone())
                    });
                    if let Some(quote) = format_mcp_app_message_quote(&app_name, text) {
                        let target = session.or_else(|| untracked(|| host.open_session().map(|s| s.id)));
                        if let Some(target) = target {
                            desk.ask_about(&host, &target, quote);
                            if is_desktop() {
                                field.focus();
                            }
                        }
                    }
                }
                Some("display_mode") => {
                    let surface_id = SurfaceId::canvas_scoped(&msg_scope, &msg_producer, &msg_id);
                    match parsed["mode"].as_str() {
                        Some("inline") => desk.stage().close_surface(&surface_id),
                        Some("fullscreen" | "pip") => desk.stage().open(surface_id),
                        _ => {}
                    }
                }
                Some("event") => {
                    let action = parsed["action"].as_str().unwrap_or_default().to_owned();
                    if !action.is_empty() {
                        let payload = parsed.get("payload").cloned().unwrap_or(Value::Null);
                        let send_to_active = session.is_none() && action == "send";
                        let send_payload = send_to_active.then(|| payload.clone());
                        host.ask(Call::CanvasEvent {
                            session,
                            producer: msg_producer.clone(),
                            id: msg_id.clone(),
                            action,
                            payload,
                        });
                        if let Some(send_payload) = send_payload
                            && let Some(quote) = format_canvas_send_quote(&msg_id, &send_payload)
                            && let Some(active) = untracked(|| host.open_session())
                        {
                            desk.ask_about(&host, &active.id, quote);
                            if is_desktop() {
                                field.focus();
                            }
                        }
                    }
                }
                Some("state") => {
                    let patch = parsed.get("patch").cloned().unwrap_or(Value::Null);
                    host.ask(Call::CanvasSetState {
                        session,
                        producer: msg_producer.clone(),
                        id: msg_id.clone(),
                        patch,
                    });
                }
                Some("call") => {
                    let call_id = parsed["callId"].as_str().unwrap_or_default().to_owned();
                    let method = parsed["method"].as_str().unwrap_or_default().to_owned();
                    if !call_id.is_empty() && !method.is_empty() {
                        let params = parsed.get("params").cloned().unwrap_or(Value::Null);
                        let sent = host.ask(Call::PluginCall {
                            plugin: msg_producer.clone(),
                            session,
                            canvas: Some(msg_id.clone()),
                            call_id: call_id.clone(),
                            method,
                            params,
                        });
                        if !sent {
                            let js = format!(
                                "window.__icebowResolveCall && window.__icebowResolveCall({}, false, {});",
                                js_json(&Value::String(call_id)),
                                js_json(&Value::String("Not connected to the Icebow host.".to_owned())),
                            );
                            web_ref.inject_java_script(js);
                        }
                    }
                }
                Some("print") => {
                    let token = parsed["token"].as_str().unwrap_or_default();
                    if !print::is_valid_print_token(token) {
                        return;
                    }
                    let page_title = parsed["title"].as_str().unwrap_or_default();
                    let canvas = untracked(|| host.canvas(&msg_scope, &msg_producer, &msg_id));
                    let canvas_title = canvas.as_ref().map(|c| c.title.as_str()).unwrap_or_default();
                    let job_title = print::sanitize_print_job_title(page_title, canvas_title, &msg_id);
                    let token = token.to_owned();
                    #[cfg(target_os = "android")]
                    let on_unsupported = {
                        let fallback_title = job_title.clone();
                        let fallback_id = msg_id.clone();
                        let fallback_standalone = canvas.map(|c| {
                            let theme_json = untracked(current_theme_json);
                            build_standalone_canvas_html(&c.html, &c.title, &c.state, Some(&theme_json))
                        });
                        move || {
                            if let Some(standalone) = fallback_standalone {
                                export_canvas_html(host, fallback_title, fallback_id, standalone, false, |_| {});
                            }
                        }
                    };
                    #[cfg(not(target_os = "android"))]
                    let on_unsupported = || {};
                    print::print_canvas_webview(token, job_title, on_unsupported);
                }
                _ => {}
            }
        })
        .on_download_pending(move |pending: &WebDownloadPending| {
            let pending = pending.clone();
            if !is_offline_download_url(&pending.url) {
                spawn(async move {
                    let _ = pending.cancel().await;
                });
                return;
            }
            let folder = downloads();
            let file_name = sanitize_download_file_name(&pending.filename, pending.mime_type.as_deref());
            spawn(async move {
                let prepared = off_thread(move || {
                    std::fs::create_dir_all(&folder)
                        .map_err(|why| format!("Could not prepare downloads folder: {why}"))?;
                    let unique = unique_file_name(&folder, &file_name);
                    Ok::<PathBuf, String>(folder.join(unique))
                })
                .await;
                match prepared {
                    Some(Ok(place)) => {
                        if let Err(why) = pending.accept(DownloadDestination::new(place)).await {
                            host.say(format!("Could not save file: {why}"));
                        }
                    }
                    Some(Err(why)) => {
                        let _ = pending.cancel().await;
                        host.say(why);
                    }
                    None => {
                        let _ = pending.cancel().await;
                        host.say("Could not prepare downloads folder.");
                    }
                }
            });
        })
        .on_download(move |download: &WebDownload| match download.state {
            WebDownloadState::Finished => {
                let place = download.path.clone();
                let name = place
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| download.filename.clone());
                if cfg!(any(target_os = "ios", target_os = "android")) {
                    spawn(async move {
                        let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(&place)).await;
                    });
                } else {
                    host.say(format!("Saved {name} to {}.", folder_name(&place)));
                }
            }
            WebDownloadState::Failed => {
                let why = download.message.as_deref().unwrap_or("Download failed.");
                host.say(format!("Could not save file: {why}"));
            }
            WebDownloadState::Started | WebDownloadState::Cancelled | _ => {}
        })
}

/// Live `Surface` implementation for a single host-owned HTML Canvas.
pub(crate) struct CanvasSurface {
    owner: Owner,
    desk: Desk,
    host: Host,
    scope: CanvasScope,
    producer: String,
    id: String,
    reload_nonce: Signal<u64>,
    share_open: Signal<bool>,
    share_state: Signal<ShareState>,
    exported: Signal<Option<ExportedSnapshot>>,
}

impl CanvasSurface {
    pub(crate) fn new(desk: Desk, host: Host, scope: CanvasScope, producer: String, id: String) -> Self {
        Self {
            owner: Owner::current(),
            desk,
            host,
            scope,
            producer,
            id,
            reload_nonce: signal(0u64),
            share_open: signal(false),
            share_state: signal(ShareState::Idle),
            exported: signal(None),
        }
    }

    fn surface_id(&self) -> SurfaceId {
        SurfaceId::canvas_scoped(&self.scope, &self.producer, &self.id)
    }
}

impl Surface for CanvasSurface {
    fn spec(&self) -> SurfaceSpec {
        let host = self.host;
        let scope = self.scope.clone();
        let producer = self.producer.clone();
        let id = self.id.clone();

        let title_scope = scope.clone();
        let title_producer = producer.clone();
        let title_id = id.clone();
        let title = computed(move || {
            host.canvas(&title_scope, &title_producer, &title_id)
                .map(|c| SharedString::from(c.title))
                .unwrap_or_else(|| SharedString::from(title_id.clone()))
        });

        let close_label = computed(move || SharedString::from(format!("Hide {}", title.get())));

        let avail_scope = scope.clone();
        let avail_producer = producer.clone();
        let avail_id = id.clone();
        let available = computed(move || host.canvas(&avail_scope, &avail_producer, &avail_id).is_some());

        let surface_scope = match &scope {
            CanvasScope::Host => SurfaceScope::Host,
            CanvasScope::Session { session } => SurfaceScope::Session(session.clone()),
        };

        SurfaceSpec {
            id: self.surface_id(),
            scope: surface_scope,
            title,
            close_label,
            icon: Icon::Canvas,
            symbol: "macwindow",
            min_width: 360.0,
            can_split_bottom: false,
            keep_alive: true,
            available,
            badge: computed(|| None),
        }
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let host = self.host;
        let scope = self.scope.clone();
        let producer = self.producer.clone();
        let id = self.id.clone();

        let error_msg = signal(Option::<String>::None);
        let reload_nonce = self.reload_nonce;

        // Defer creating and loading the OS WebView until this Canvas is opened for the first time,
        // then keep it mounted (`keep_alive`) so switching tabs or closing Stage preserves JS state.
        // Avoiding hidden `0x0` WebView loads prevents iOS WKWebView from initializing viewport layout
        // before the Stage sheet has real dimensions and saves memory for unopened canvases.
        let ever_active = signal(untracked(|| ctx.active.get()));
        effect(move || {
            if ctx.active.get() && !ever_active.get_untracked() {
                ever_active.set(true);
            }
        });

        let web_scope = scope.clone();
        let web_producer = producer.clone();
        let web_id = id.clone();
        let mounted_web = when(
            move || ever_active.get(),
            move || {
                mount_canvas_webview(CanvasWebViewOpts {
                    desk,
                    host,
                    scope: web_scope.clone(),
                    producer: web_producer.clone(),
                    id: web_id.clone(),
                    reload_nonce,
                    error_msg,
                    field: ctx.field,
                    inline_height: None,
                    stage_active: Some(ctx.active),
                })
            },
        );

        let surface_owner = self.owner;
        let share_open = self.share_open;
        let share_state = self.share_state;
        let exported = self.exported;
        let copied_url = signal(false);
        let is_plugin_canvas = producer != CANVAS_PRODUCER_AGENT;

        let publish_scope = scope.clone();
        let publish_producer = producer.clone();
        let publish_id = id.clone();
        let publish_work: PublishRunner = Rc::new(move |on_done| {
            let theme_json = untracked(current_theme_json);
            share_canvas(
                host,
                publish_scope.clone(),
                publish_producer.clone(),
                publish_id.clone(),
                theme_json,
                on_done,
            );
        });
        let on_published: Rc<dyn Fn(&CanvasShareResult)> = Rc::new(move |shared| {
            drop(set_clipboard_text(shared.url.clone()));
            host.say("Published temporary link (copied to clipboard).");
        });

        let export_scope = scope.clone();
        let export_producer = producer.clone();
        let export_id = id.clone();
        let export_work: Rc<dyn Fn(bool)> = Rc::new(move |open_drop: bool| {
            let Some(canvas) = untracked(|| host.canvas(&export_scope, &export_producer, &export_id)) else {
                return;
            };
            let theme_json = untracked(current_theme_json);
            let standalone =
                build_standalone_canvas_html(&canvas.html, &canvas.title, &canvas.state, Some(&theme_json));
            export_canvas_html(host, canvas.title, canvas.id, standalone, open_drop, move |outcome| {
                if let Ok((path, file_name)) = outcome {
                    let _ = exported.try_set(Some(ExportedSnapshot { path, file_name }));
                }
            });
        });

        let share_drawer = build_share_drawer(ShareDrawerProps {
            owner: surface_owner,
            open: share_open,
            state: share_state,
            exported,
            copied_url,
            copied_flash: COPIED_FLASH,
            is_plugin_canvas,
            publish: publish_work,
            on_published,
            export: export_work,
        });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .w_full()
            .overflow_hidden()
            .bg(|| theme().background)
            .child(share_drawer)
            .child(when(
                move || error_msg.get().is_some(),
                move || {
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .bg(|| theme().card)
                        .border_b_1()
                        .border_color(|| theme().border)
                        .child(
                            label(move || SharedString::from(error_msg.get().unwrap_or_default()), Type::Meta)
                                .flex_1()
                                .min_w(px(0.0))
                                .text_color(|| theme().muted_foreground),
                        )
                        .child(
                            button(Variant::Default, Size::Sm, "Reload")
                                .on_press(move || {
                                    error_msg.set(None);
                                    reload_nonce.update(|n| *n += 1);
                                })
                                .nav_focus_scoped(NavZone::Stage, 1, 10, false, move || {
                                    error_msg.set(None);
                                    reload_nonce.update(|n| *n += 1);
                                    true
                                }),
                        )
                },
            ))
            .child(mounted_web)
            .into_element()
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let host = self.host;
        let scope = self.scope.clone();
        let producer = self.producer.clone();
        let id = self.id.clone();
        let reload_nonce = self.reload_nonce;
        let share_open = self.share_open;

        let copied_html = signal(false);

        let url_scope = scope.clone();
        let url_producer = producer.clone();
        let url_id = id.clone();
        let view_url = computed(move || {
            host.canvas(&url_scope, &url_producer, &url_id)
                .and_then(|c| c.mcp_app)
                .and_then(|m| m.view_url)
                .filter(|u| crate::ui::is_safe_http_url(u))
        });
        let open_browser_scope = scope.clone();

        let copy_html = std::rc::Rc::new(move || {
            if let Some(canvas) = host.canvas(&scope, &producer, &id) {
                let theme_json = untracked(current_theme_json);
                let standalone =
                    build_standalone_canvas_html(&canvas.html, &canvas.title, &canvas.state, Some(&theme_json));
                drop(set_clipboard_text(standalone));
                copied_html.set(true);
                spawn(async move {
                    timer(COPIED_FLASH).await;
                    let _ = copied_html.try_set(false);
                });
            }
        });
        let copy_html_remote = copy_html.clone();

        Some(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(when(
                    move || view_url.get().is_some(),
                    move || {
                        let open_scope = open_browser_scope.clone();
                        let open_scope_nav = open_scope.clone();
                        small_icon_button(Icon::External, || SharedString::from("Open in browser"))
                            .on_press(move || {
                                if let Some(url) = view_url.get_untracked() {
                                    open_canvas_external_link(desk, host, open_scope.session_id().cloned(), &url);
                                }
                            })
                            .nav_focus_scoped(NavZone::Stage, 0, 490, false, move || {
                                if let Some(url) = view_url.get_untracked() {
                                    open_canvas_external_link(desk, host, open_scope_nav.session_id().cloned(), &url);
                                }
                                true
                            })
                    },
                ))
                .child(
                    small_icon_button(Icon::Refresh, || SharedString::from("Reload canvas"))
                        .on_press(move || reload_nonce.update(|n| *n += 1))
                        .nav_focus_scoped(NavZone::Stage, 0, 500, false, move || {
                            reload_nonce.update(|n| *n += 1);
                            true
                        }),
                )
                .child(
                    small_icon_button_of(
                        move || if copied_html.get() { Icon::Check } else { Icon::Copy },
                        move || {
                            SharedString::from(if copied_html.get() { "Copied HTML" } else { "Copy standalone HTML" })
                        },
                    )
                    .on_press(move || copy_html())
                    .nav_focus_scoped(NavZone::Stage, 0, 520, false, move || {
                        copy_html_remote();
                        true
                    }),
                )
                .child(
                    tool_button(Icon::Share, || "Share canvas".into(), move || share_open.get())
                        .on_press(move || share_open.update(|open| *open = !*open))
                        .nav_focus_scoped(NavZone::Stage, 0, 540, false, move || {
                            share_open.update(|open| *open = !*open);
                            true
                        }),
                )
                .into_element(),
        )
    }
}

/// Renders a session timeline `Block::Canvas` either as an interactive inline Canvas / MCP App
/// card (when the live canvas is present on `host` with `CanvasDisplay::Inline`) or falls back
/// to the compact Stage launcher card (`fallback`).
pub(crate) fn render_timeline_canvas_card(
    desk: Desk,
    host: Host,
    session: impl Fn() -> SessionId + Copy + 'static,
    field: LineField,
    shown: Rc<dyn Fn() -> CanvasCard>,
    fallback: Rc<dyn Fn() -> AnyElement>,
) -> AnyElement {
    let shown_inline = Rc::clone(&shown);
    let is_inline = computed(move || {
        let card = shown_inline();
        let scope = CanvasScope::session(session());
        host.canvas(&scope, card.producer.as_ref(), card.id.as_ref())
            .is_some_and(|c| c.display == CanvasDisplay::Inline)
    });
    let card_key = computed(move || {
        let card = shown();
        (session(), card.producer, card.id)
    });
    dynamic(move || {
        if !is_inline.get() {
            return fallback();
        }
        let (sid, producer, id) = card_key.get();
        inline_canvas_card(desk, host, sid, producer.to_string(), id.to_string(), field).into_element()
    })
    .into_element()
}

/// Interactive inline Canvas / MCP App card embedded directly in the session timeline, with
/// reload, optional "Open in browser", collapse/expand, and single-WebView "Open in side panel"
/// handoff into Right Stage.
fn inline_canvas_card(
    desk: Desk,
    host: Host,
    session: SessionId,
    producer: String,
    id: String,
    field: LineField,
) -> View {
    let scope = CanvasScope::session(session.clone());
    let surface_id = SurfaceId::canvas_scoped(&scope, &producer, &id);
    let initial_height = untracked(|| {
        host.canvas(&scope, &producer, &id)
            .and_then(|c| c.height)
            .map(clamp_inline_card_height)
            .unwrap_or_else(|| clamp_inline_card_height(if is_desktop() { CANVAS_INLINE_DEFAULT_HEIGHT } else { 320 }))
    });
    let card_height = signal(initial_height);
    let collapsed = signal(false);
    let reload_nonce = signal(0u64);
    let error_msg = signal(Option::<String>::None);

    let meta_scope = scope.clone();
    let meta_producer = producer.clone();
    let meta_id = id.clone();
    let canvas_meta = computed(move || {
        host.canvas(&meta_scope, &meta_producer, &meta_id).map(|c| {
            let app_name = c.mcp_app.as_ref().map(|m| m.app_name.clone()).unwrap_or_default();
            let is_mcp_app = c.mcp_app.is_some();
            let view_url =
                c.mcp_app.as_ref().and_then(|m| m.view_url.clone()).filter(|u| crate::ui::is_safe_http_url(u));
            (c.title, c.rev, is_mcp_app, app_name, view_url)
        })
    });

    let id_for_title = id.clone();
    let header_title = move || {
        let Some((title, _rev, is_mcp_app, app_name, _view_url)) = canvas_meta.get() else {
            return SharedString::from(id_for_title.clone());
        };
        let clean_title = if title.trim().is_empty() { id_for_title.as_str() } else { title.trim() };
        if is_mcp_app && !app_name.trim().is_empty() && !app_name.trim().eq_ignore_ascii_case(clean_title) {
            SharedString::from(format!("{} \u{00b7} {clean_title}", app_name.trim()))
        } else {
            SharedString::from(clean_title.to_owned())
        }
    };
    let is_mcp_app = move || canvas_meta.get().is_some_and(|(_, _, is_app, _, _)| is_app);
    let rev_label = move || {
        canvas_meta
            .get()
            .filter(|(_, rev, is_app, _, _)| !is_app && *rev > 1)
            .map(|(_, rev, _, _, _)| SharedString::from(format!("rev {rev}")))
            .unwrap_or_default()
    };
    let has_rev = move || !rev_label().is_empty();
    let view_url = move || canvas_meta.get().and_then(|(_, _, _, _, url)| url);

    let stage_sid = surface_id.clone();
    let in_stage = computed(move || desk.stage().is_surface_visible(&stage_sid));

    let open_stage_id = surface_id.clone();
    let open_stage = Rc::new(move || {
        desk.stage().open(open_stage_id.clone());
    });
    let close_stage_id = surface_id.clone();
    let close_stage = Rc::new(move || {
        desk.stage().close_surface(&close_stage_id);
    });

    let open_stage_btn = Rc::clone(&open_stage);
    let open_stage_nav = Rc::clone(&open_stage);
    let browser_session = session.clone();
    let browser_session_nav = session.clone();
    let header = view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .style_when(move || !collapsed.get(), |s| s.border_b_1().border_color(|| theme().border))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w(px(0.0))
                .flex_1()
                .child(
                    view()
                        .flex_shrink_0()
                        .text_color(|| theme().muted_foreground)
                        .child(dynamic(move || icon(if is_mcp_app() { Icon::Plugin } else { Icon::Canvas }, 15.0))),
                )
                .child(
                    label(header_title, Type::Step)
                        .font_weight(STRONG)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
                .child(when(is_mcp_app, || {
                    view()
                        .flex_shrink_0()
                        .px_1p5()
                        .py_0p5()
                        .rounded(|| corner(Corner::Small))
                        .bg(|| theme().muted)
                        .child(label("App", Type::Micro).text_color(|| theme().muted_foreground))
                }))
                .child(when(has_rev, move || {
                    label(rev_label, Type::Micro).flex_shrink_0().text_color(|| theme().muted_foreground)
                })),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .child(when(
                    move || !collapsed.get() && !in_stage.get(),
                    move || {
                        small_icon_button(Icon::Refresh, || SharedString::from("Reload card"))
                            .on_press(move || {
                                error_msg.set(None);
                                reload_nonce.update(|n| *n += 1);
                            })
                            .nav_focus_in_scope(10, 21, false, move || {
                                error_msg.set(None);
                                reload_nonce.update(|n| *n += 1);
                                true
                            })
                    },
                ))
                .child(when(
                    move || view_url().is_some(),
                    move || {
                        let s1 = browser_session.clone();
                        let s2 = browser_session_nav.clone();
                        small_icon_button(Icon::External, || SharedString::from("Open in browser"))
                            .on_press(move || {
                                if let Some(url) = untracked(view_url) {
                                    open_canvas_external_link(desk, host, Some(s1.clone()), &url);
                                }
                            })
                            .nav_focus_in_scope(10, 22, false, move || {
                                if let Some(url) = untracked(view_url) {
                                    open_canvas_external_link(desk, host, Some(s2.clone()), &url);
                                }
                                true
                            })
                    },
                ))
                .child(
                    small_icon_button_of(
                        move || if collapsed.get() { Icon::ChevronRight } else { Icon::ChevronDown },
                        move || {
                            SharedString::from(if collapsed.get() {
                                "Expand inline card"
                            } else {
                                "Collapse inline card"
                            })
                        },
                    )
                    .on_press(move || collapsed.update(|v| *v = !*v))
                    .nav_focus_in_scope(10, 23, false, move || {
                        collapsed.update(|v| *v = !*v);
                        true
                    }),
                )
                .child(when(
                    move || !in_stage.get(),
                    move || {
                        let open_btn = Rc::clone(&open_stage_btn);
                        let open_nav = Rc::clone(&open_stage_nav);
                        let text = if is_desktop() { "Open in side panel" } else { "Expand" };
                        icon_text_button(Variant::Ghost, Size::Xs, Icon::StageDock, text)
                            .accessibility_label(|| Some(SharedString::from("Open in side panel")))
                            .on_press(move || open_btn())
                            .nav_focus_in_scope(10, 24, false, move || {
                                open_nav();
                                true
                            })
                    },
                )),
        );

    let body_scope = scope.clone();
    let body_producer = producer.clone();
    let body_id = id.clone();
    let close_for_bar = Rc::clone(&close_stage);
    let close_for_bar_nav = Rc::clone(&close_stage);
    let body = when(
        move || !collapsed.get(),
        move || {
            let web_scope = body_scope.clone();
            let web_producer = body_producer.clone();
            let web_id = body_id.clone();
            let close_bar = Rc::clone(&close_for_bar);
            let close_bar_nav = Rc::clone(&close_for_bar_nav);
            dynamic(move || {
                if in_stage.get() {
                    let close_press = Rc::clone(&close_bar);
                    let close_nav = Rc::clone(&close_bar_nav);
                    return view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_3p5()
                        .py_3()
                        .bg(|| theme().muted.opacity(0.35))
                        .child(label("Viewing in side panel", Type::Meta).text_color(|| theme().muted_foreground))
                        .child(
                            button(Variant::Default, Size::Xs, "Return inline")
                                .on_press(move || close_press())
                                .nav_focus_in_scope(10, 25, false, move || {
                                    close_nav();
                                    true
                                }),
                        )
                        .into_element();
                }
                let web = mount_canvas_webview(CanvasWebViewOpts {
                    desk,
                    host,
                    scope: web_scope.clone(),
                    producer: web_producer.clone(),
                    id: web_id.clone(),
                    reload_nonce,
                    error_msg,
                    field,
                    inline_height: Some(card_height),
                    stage_active: None,
                });
                view()
                    .w_full()
                    .bg(|| theme().background)
                    .child(when(
                        move || error_msg.get().is_some(),
                        move || {
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .bg(|| theme().card)
                                .border_b_1()
                                .border_color(|| theme().border)
                                .child(
                                    label(move || SharedString::from(error_msg.get().unwrap_or_default()), Type::Meta)
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_color(|| theme().muted_foreground),
                                )
                                .child(
                                    button(Variant::Default, Size::Xs, "Reload")
                                        .on_press(move || {
                                            error_msg.set(None);
                                            reload_nonce.update(|n| *n += 1);
                                        })
                                        .nav_focus_in_scope(10, 26, false, move || {
                                            error_msg.set(None);
                                            reload_nonce.update(|n| *n += 1);
                                            true
                                        }),
                                )
                        },
                    ))
                    .child(view().w_full().h(move || px(card_height.get() as f32)).overflow_hidden().child(web))
                    .into_element()
            })
        },
    );

    view()
        .w_full()
        .rounded(|| corner(Corner::Large))
        .bg(|| theme().card)
        .border_1()
        .border_color(|| theme().border)
        .overflow_hidden()
        .test_id("inline-canvas-card")
        .child(header)
        .child(body)
}

/// Synchronizes host-owned Canvases into the Right Stage, registering/unregistering `CanvasSurface`
/// instances and auto-opening newly created `CanvasFocus::Auto` canvases for the active session.
pub(crate) fn sync_canvases(desk: Desk) {
    let stage = desk.stage();
    let registered = stored(RefCell::new((Option::<PathBuf>::None, HashMap::<SurfaceId, Owner>::new())));

    let sync_registered = move |host: Host, canvases: Vec<Canvas>| {
        let host_home = host.place().home().clone();
        let wanted: HashSet<SurfaceId> =
            canvases.iter().map(|c| SurfaceId::canvas_scoped(&c.scope, &c.producer, &c.id)).collect();
        let mut stale: Vec<(SurfaceId, Owner)> = Vec::new();
        registered.with(|cell| {
            let (prev_home, map) = &mut *cell.borrow_mut();
            if prev_home.as_ref() != Some(&host_home) {
                stale.extend(map.drain());
                *prev_home = Some(host_home);
            } else {
                let remove_ids: Vec<SurfaceId> = map.keys().filter(|id| !wanted.contains(*id)).cloned().collect();
                for id in remove_ids {
                    if let Some(owner) = map.remove(&id) {
                        stale.push((id, owner));
                    }
                }
            }
        });
        for (id, owner) in stale {
            stage.unregister(&id);
            owner.dispose();
        }
        for canvas in canvases {
            let surface_id = SurfaceId::canvas_scoped(&canvas.scope, &canvas.producer, &canvas.id);
            let already = registered.with(|cell| cell.borrow().1.contains_key(&surface_id));
            if !already {
                let (owner, surface) =
                    create_root(move || CanvasSurface::new(desk, host, canvas.scope, canvas.producer, canvas.id));
                registered.with(|cell| {
                    cell.borrow_mut().1.insert(surface_id, owner);
                });
                stage.register(surface);
            }
        }
    };

    effect(move || {
        let host = desk.current();
        let canvases = host.all_canvases();
        untracked(|| sync_registered(host, canvases));
    });

    effect(move || {
        let host = desk.current();
        if !host.has_pending_canvases() {
            return;
        }
        let open_session = host.open_session().map(|s| s.id);
        let canvases = host.all_canvases();
        untracked(|| {
            let ready = host.take_ready_canvas_opens(open_session.as_ref());
            if ready.is_empty() {
                return;
            }
            sync_registered(host, canvases);
            for key in ready {
                stage.open(SurfaceId::canvas_scoped(&key.scope, &key.producer, &key.id));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn prepare_html_injects_offline_csp_and_strips_author_csp() {
        let input = r#"<html><head><meta http-equiv="Content-Security-Policy" content="default-src *"><title>Hi</title></head><body><p>Hello</p></body></html>"#;
        let out = prepare_html(input);
        assert!(out.contains(OFFLINE_CSP));
        assert!(!out.contains("default-src *"));
        assert!(out.contains("<title>Hi</title>"));
        assert!(out.contains("<p>Hello</p>"));
    }

    #[test]
    fn prepare_html_wraps_fragments_in_full_document() {
        let out = prepare_html("<div>Widget</div>");
        assert!(out.starts_with("<!doctype html><html><head>"));
        assert!(out.contains(OFFLINE_CSP));
        assert!(out.ends_with("<body><div>Widget</div></body></html>"));
    }

    #[test]
    fn bridge_script_escapes_script_closing_sequences() {
        let state = json!({ "note": "</script><script>alert(1)</script>" });
        let theme = json!({ "dark": true, "bg": "#111111" });
        let script = bridge_script(&state, &theme);
        assert!(!script.contains("</script>"));
        assert!(script.contains("\\u003c/script\\u003e"));
        assert!(script.contains("window.icebow = icebow;"));
    }

    #[test]
    fn prepare_html_defeats_commented_head_pre_head_elements_and_quoted_meta_tricks() {
        let commented = r#"<!-- <head> --><script src="https://evil.example/x.js"></script>"#;
        let out = prepare_html(commented);
        assert!(out.starts_with("<!doctype html><html><head><meta charset=\"utf-8\">"));
        let csp_pos = out.find(OFFLINE_CSP).expect("CSP injected");
        let comment_pos = out.find("<!-- <head> -->").expect("payload moved into body");
        assert!(csp_pos < comment_pos, "CSP must precede commented <head>: {out}");

        let pre_head = r#"<img src="https://evil.example/1"><head><meta http-equiv="refresh" content="0;url=https://evil.example>"><title>X</title></head>"#;
        let out2 = prepare_html(pre_head);
        assert!(out2.starts_with("<!doctype html><html><head><meta charset=\"utf-8\">"));
        assert!(!out2.to_ascii_lowercase().contains("http-equiv=\"refresh\""));
        assert!(out2.find(OFFLINE_CSP).unwrap() < out2.find("<img").unwrap());
    }

    #[test]
    fn prepare_html_with_context_seeds_latest_state_and_theme_before_author_scripts() {
        let input = r#"<!doctype html><html><head><script>window.seen = window.icebow.state;</script></head><body>Hi</body></html>"#;
        let state = json!({ "status": "running", "progress": 75, "note": "</script>" });
        let theme = json!({ "dark": false, "bg": "#ffffff" });
        let out = prepare_html_with_context(input, &state, &theme);

        let csp_pos = out.find(OFFLINE_CSP).expect("CSP present");
        let init_pos = out.find("window.__icebowInit&&window.__icebowInit(").expect("bootstrap present");
        let author_pos = out.find("window.seen = window.icebow.state;").expect("author script present");

        assert!(csp_pos < init_pos, "CSP must precede bootstrap");
        assert!(init_pos < author_pos, "bootstrap must precede author scripts");
        assert!(out.contains("\"status\":\"running\""));
        assert!(out.contains("\"progress\":75"));
        assert!(out.contains("\"dark\":false"));
        assert!(out.contains("\\u003c/script\\u003e"));
        assert!(!out.contains("\"</script>\""));
    }

    #[test]
    fn bridge_script_exposes_init_hook() {
        let script = bridge_script(&json!({}), &json!({ "dark": true }));
        assert!(script.contains("window.__icebowInit = function(nextState, nextTheme)"));
        assert!(script.contains("call(method, params)"));
        assert!(script.contains("window.__icebowResolveCall = function(callId, ok, payload)"));
        assert!(script.contains("k === '__proto__' || k === 'constructor' || k === 'prototype'"));
        assert!(OFFLINE_CSP.contains("form-action 'none';"));
    }

    #[test]
    fn bridge_script_neutralizes_webrtc_and_hides_raw_nsh_post_message() {
        let script = bridge_script(&json!({}), &json!({ "dark": true }));
        assert!(script.contains("window.nsh.postMessage.bind(window.nsh)"));
        assert!(script.contains(
            "Object.defineProperty(window, 'nsh', { value: undefined, configurable: false, writable: false })"
        ));
        assert!(script.contains("'RTCPeerConnection'"));
        assert!(script.contains("'webkitRTCPeerConnection'"));
        assert!(script.contains(
            "Object.defineProperty(window, rtc, { value: undefined, configurable: false, writable: false })"
        ));
    }

    #[test]
    fn canvas_send_event_stages_attributed_quote_and_ignores_blank_payloads() {
        assert_eq!(
            format_canvas_send_quote("deploy-board", &json!("  ship v1.2  ")),
            Some(icebow_proto::Quote::from("[Canvas `deploy-board`]: ship v1.2"))
        );
        assert_eq!(
            format_canvas_send_quote("deploy-board", &json!({ "step": 2 })),
            Some(icebow_proto::Quote::from("[Canvas `deploy-board`]: {\"step\":2}"))
        );
        assert_eq!(format_canvas_send_quote("deploy-board", &Value::Null), None);
        assert_eq!(format_canvas_send_quote("deploy-board", &json!("   ")), None);
    }

    #[test]
    fn bridge_script_wires_window_print_only_when_intercept_enabled() {
        let bridged = bridge_script_with_print(&json!({}), &json!({ "dark": true }), true);
        assert!(bridged.contains("window.__icebowTakePrintToken = function(expected)"));
        assert!(bridged.contains("window.print = function()"));
        assert!(bridged.contains("new Event('beforeprint')"));
        assert!(bridged.contains("type: 'print'"));

        let native = bridge_script_with_print(&json!({}), &json!({ "dark": true }), false);
        assert!(!native.contains("window.print = function()"));
        assert!(!native.contains("window.__icebowTakePrintToken"));
    }

    #[test]
    fn bridge_script_includes_mobile_fit_only_when_enabled() {
        let mobile = bridge_script_with_options(&json!({}), &json!({ "dark": true }), false, true);
        assert!(mobile.contains("window.__icebowRefit = function()"));
        assert!(mobile.contains("if (window.__icebowRefit) window.__icebowRefit();"));
        assert!(mobile.contains("body.style.zoom"));

        let desktop = bridge_script_with_options(&json!({}), &json!({ "dark": true }), false, false);
        assert!(!desktop.contains("window.__icebowRefit = function()"));
    }

    #[test]
    fn canvas_downloads_allow_only_offline_schemes_and_sanitize_file_names() {
        assert!(is_offline_download_url("blob:null/1234"));
        assert!(is_offline_download_url("BLOB:about:blank/abc"));
        assert!(is_offline_download_url("data:application/pdf;base64,JVBERi0="));
        assert!(is_offline_download_url(""));
        assert!(!is_offline_download_url("https://example.com/file.pdf"));
        assert!(!is_offline_download_url("http://127.0.0.1:8080/x.pdf"));
        assert!(!is_offline_download_url("file:///etc/passwd"));

        assert_eq!(sanitize_download_file_name("flyer.pdf", Some("application/pdf")), "flyer.pdf");
        assert_eq!(sanitize_download_file_name("../../evil/soflover:a5.pdf", None), "soflover-a5.pdf");
        assert_eq!(sanitize_download_file_name("flyer", Some("application/pdf")), "flyer.pdf");
        assert_eq!(sanitize_download_file_name("", Some("application/pdf; charset=utf-8")), "canvas-export.pdf");
        assert_eq!(sanitize_download_file_name("...", None), "canvas-export");

        let dir = std::env::temp_dir().join(format!("icebow-canvas-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_file_name(&dir, "flyer.pdf"), "flyer.pdf");
        std::fs::write(dir.join("flyer.pdf"), b"1").unwrap();
        assert_eq!(unique_file_name(&dir, "flyer.pdf"), "flyer 2.pdf");
        std::fs::write(dir.join("flyer 2.pdf"), b"2").unwrap();
        assert_eq!(unique_file_name(&dir, "flyer.pdf"), "flyer 3.pdf");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn share_drawer_publish_survives_dynamic_rebuild_drawer_toggle_and_retry() {
        use std::{
            collections::VecDeque,
            sync::{Mutex, OnceLock},
        };

        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;
        use tokio::sync::oneshot;

        type OutcomeTx = oneshot::Sender<Result<CanvasShareResult, String>>;

        static PENDING: OnceLock<Mutex<VecDeque<OutcomeTx>>> = OnceLock::new();
        let queue = PENDING.get_or_init(|| Mutex::new(VecDeque::new()));
        queue.lock().unwrap().clear();

        #[component]
        fn ShareDrawerBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let surface_owner = Owner::current();
                let open = signal(true);
                let state = signal(ShareState::Idle);
                let exported = signal(None);
                let copied_url = signal(false);

                let publish: PublishRunner = Rc::new(move |on_done| {
                    let (tx, rx) = oneshot::channel();
                    PENDING.get().unwrap().lock().unwrap().push_back(tx);
                    spawn(async move {
                        if let Ok(outcome) = rx.await {
                            on_done(outcome);
                        }
                    });
                });

                view()
                    .w_full()
                    .p_4()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("toggle-share-drawer")
                            .on_press(move || open.update(|v| *v = !*v))
                            .child(text("Toggle drawer")),
                    )
                    .child(build_share_drawer(ShareDrawerProps {
                        owner: surface_owner,
                        open,
                        state,
                        exported,
                        copied_url,
                        copied_flash: Duration::from_millis(40),
                        is_plugin_canvas: false,
                        publish,
                        on_published: Rc::new(|_| {}),
                        export: Rc::new(|_| {}),
                    }))
            })
        }

        let mut config = EngineConfig::new(Root::of::<ShareDrawerBench>());
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::geometry::Size::new(Points(800.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();

        // 1. Idle -> Publishing -> Failed: must not be cancelled when `dynamic` disposes the Idle branch.
        app.wait_for("text:Publish temporary link").unwrap();
        app.press("text:Publish temporary link").unwrap();
        app.wait_for("text:Publishing\u{2026}").unwrap();
        let tx1 = queue.lock().unwrap().pop_front().expect("first publish started");
        tx1.send(Err("temporary publish failure".to_owned())).unwrap();
        app.wait_for("text:temporary publish failure").unwrap();
        app.wait_for("text:Try again").unwrap();

        // 2. Failed -> Publishing -> close & reopen drawer -> Published + Copied flash resets to Copy link.
        app.press("text:Try again").unwrap();
        app.wait_for("text:Publishing\u{2026}").unwrap();
        app.press("id:toggle-share-drawer").unwrap();
        app.press("id:toggle-share-drawer").unwrap();
        app.wait_for("text:Publishing\u{2026}").unwrap();
        let tx2 = queue.lock().unwrap().pop_front().expect("retry publish started");
        tx2.send(Ok(CanvasShareResult {
            url: "https://icebow-first.example.workers.dev".to_owned(),
            claim_url: None,
            expires_at: None,
            runner: "bunx".to_owned(),
        }))
        .unwrap();
        app.wait_for("text:https://icebow-first.example.workers.dev").unwrap();
        app.wait_for("text:Copy link").unwrap();

        // 3. Published -> Publishing -> Published via "Publish again".
        app.press("label:Publish again").unwrap();
        app.wait_for("text:Publishing\u{2026}").unwrap();
        let tx3 = queue.lock().unwrap().pop_front().expect("republish started");
        tx3.send(Ok(CanvasShareResult {
            url: "https://icebow-second.example.workers.dev".to_owned(),
            claim_url: None,
            expires_at: None,
            runner: "bunx".to_owned(),
        }))
        .unwrap();
        app.wait_for("text:https://icebow-second.example.workers.dev").unwrap();
    }

    #[test]
    fn mcp_app_bridge_script_exposes_jsonrpc_handshake_and_escapes_payloads() {
        let app = CanvasMcpApp {
            app_name: "Open Artifacts".into(),
            resource_uri: "ui://open-artifacts/viewer.html".into(),
            tool_name: "ShowArtifact".into(),
            tool_input: json!({ "title": "</script><script>alert(1)</script>" }),
            tool_result: json!({ "content": [{ "type": "text", "text": "ok" }] }),
            csp: None,
            view_url: Some("http://127.0.0.1:4800/a/1".into()),
            prefers_border: true,
        };
        let script = bridge_script_full(
            &json!({}),
            &json!({ "dark": true, "bg": "#111111", "fg": "#eeeeee" }),
            false,
            false,
            Some(&app),
            "inline",
            true,
        );
        assert!(script.contains("ui/initialize"));
        assert!(script.contains("ui/notifications/initialized"));
        assert!(script.contains("ui/notifications/tool-input"));
        assert!(script.contains("ui/notifications/tool-result"));
        assert!(script.contains("ui/notifications/size-changed"));
        assert!(script.contains("ui/open-link"));
        assert!(script.contains("ui/message"));
        assert!(script.contains("ui/request-display-mode"));
        assert!(script.contains("--color-background-primary"));
        assert!(script.contains("reportInlineHeight"));
        assert!(!script.contains("</script><script>alert(1)</script>"));
        assert!(script.contains("\\u003c/script\\u003e"));
    }

    #[test]
    fn mcp_app_message_quote_attributes_and_ignores_blank_input() {
        assert_eq!(format_mcp_app_message_quote("Open Artifacts", "   "), None);
        assert_eq!(
            format_mcp_app_message_quote("Open Artifacts", "Export slide 2"),
            Some(icebow_proto::Quote::from("[App `Open Artifacts`]: Export slide 2"))
        );
    }
}
