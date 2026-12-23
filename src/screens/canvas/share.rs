use super::*;
use crate::i18n::{Tr, tr, tr_args_string, tr_string};

pub(super) const COPIED_FLASH: Duration = Duration::from_millis(1600);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) enum ShareState {
    #[default]
    Idle,
    Publishing,
    Published(CanvasShareResult),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExportedSnapshot {
    pub(super) path: PathBuf,
    pub(super) file_name: String,
}

pub(super) fn canvas_html_file_name(preferred: &str) -> String {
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

pub(super) fn is_offline_download_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.is_empty()
        || trimmed
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("blob:") || prefix.eq_ignore_ascii_case("data:"))
}

pub(super) fn sanitize_download_file_name(suggested: &str, mime_type: Option<&str>) -> String {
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

pub(super) fn unique_file_name(folder: &Path, name: &str) -> String {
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

pub(super) fn folder_name(file: &Path) -> String {
    file.parent()
        .and_then(|folder| folder.file_name())
        .map_or_else(|| tr_string("app.panels_file.this_device"), |folder| folder.to_string_lossy().into_owned())
}

pub(super) fn write_canvas_html(folder: &Path, preferred_name: &str, html: &str) -> Result<(PathBuf, String), String> {
    std::fs::create_dir_all(folder)
        .map_err(|why| tr_args_string("app.screens_canvas.could_not_prepare_downloads_folder_why", &[("why", &why)]))?;
    let file_name = unique_html_file_name(folder, &canvas_html_file_name(preferred_name));
    let place = folder.join(&file_name);
    std::fs::write(&place, html.as_bytes())
        .map_err(|why| tr_args_string("app.canvas_share.could_not_save_canvas_html_why", &[("why", &why)]))?;
    Ok((place, file_name))
}

/// Publishes a standalone snapshot of a Canvas to Cloudflare Drop via `icebowd`
/// (`cf deploy ./public --temporary-account`), invoking `on_done` on the UI thread when finished.
pub(super) fn share_canvas(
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
                .map_err(|why| tr_args_string("app.canvas_share.unexpected_response_from_host_why", &[("why", &why)]))
        })
        .await;
        let outcome = match reply {
            Some(result) => result,
            None => Err(tr_string("app.canvas_share.publishing_the_canvas_did_not_complete")),
        };
        on_done(outcome);
    });
}

/// Saves a standalone HTML snapshot of a Canvas to the local Downloads folder (or opens the
/// system share sheet on mobile). When `open_drop` is true, also reveals the file on desktop
/// and opens `https://www.cloudflare.com/drop/` so it can be dragged in directly.
pub(super) fn export_canvas_html(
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
                    host.say(tr_args_string(
                        "app.canvas_share.saved_file_name_drag_it_onto_cloudflare",
                        &[("file_name", &file_name)],
                    ));
                } else {
                    host.say(tr_args_string(
                        "app.canvas_share.saved_file_name_to_folder",
                        &[("file_name", &file_name), ("folder", &folder_name(&place))],
                    ));
                }
                Ok((place, file_name))
            }
            Some(Err(why)) => {
                host.say(why.clone());
                Err(why)
            }
            None => {
                let msg = tr_string("app.canvas_share.could_not_save_canvas_html");
                host.say(msg.clone());
                Err(msg)
            }
        };
        on_done(outcome);
    });
}

pub(super) type PublishRunner = Rc<dyn Fn(Box<dyn FnOnce(Result<CanvasShareResult, String>)>)>;

pub(super) struct ShareDrawerProps {
    pub(super) owner: Owner,
    pub(super) open: Signal<bool>,
    pub(super) state: Signal<ShareState>,
    pub(super) exported: Signal<Option<ExportedSnapshot>>,
    pub(super) copied_url: Signal<bool>,
    pub(super) copied_flash: Duration,
    pub(super) is_plugin_canvas: bool,
    pub(super) publish: PublishRunner,
    pub(super) on_published: Rc<dyn Fn(&CanvasShareResult)>,
    pub(super) export: Rc<dyn Fn(bool)>,
}

pub(super) fn build_share_drawer(props: ShareDrawerProps) -> impl IntoElement {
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
        if matches!(untracked(|| state.try_get()), None | Some(ShareState::Publishing)) {
            return;
        }
        if !state.try_set(ShareState::Publishing) {
            return;
        }
        let _ = copied_url.try_set(false);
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
        move || open.try_get().unwrap_or(false),
        move || {
            let publish_action = Rc::clone(&trigger_publish);
            let save_html_action = Rc::clone(&trigger_export);
            let open_drop_action = Rc::clone(&trigger_export);
            focus_scope(
                NavZone::Stage,
                move || open.try_get().unwrap_or(false),
                true,
                Some(Rc::new(move || {
                    let _ = open.try_set(false);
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
                                        .child(
                                            label(Tr("app.screens_canvas.share_canvas"), Type::Step)
                                                .font_weight(STRONG),
                                        )
                                        .child(
                                            label(
                                                Tr("app.canvas_share.publishes_a_standalone_snapshot_public_t"),
                                                Type::Meta,
                                            )
                                            .text_color(|| theme().muted_foreground),
                                        ),
                                )
                                .child(
                                    small_icon_button(Icon::Close, || tr("app.canvas_share.close_share_panel"))
                                        .on_press(move || {
                                            let _ = open.try_set(false);
                                        })
                                        .nav_focus_in_trap(0, 100, false, move || {
                                            let _ = open.try_set(false);
                                            true
                                        }),
                                ),
                        )
                        .child(when(
                            move || is_plugin_canvas,
                            || {
                                label(Tr("app.canvas_share.plugin_canvas_live_host_actions_are_disa"), Type::Micro)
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
                            match state.try_get().unwrap_or(ShareState::Idle) {
                                ShareState::Idle => view()
                                    .gap_1()
                                    .child(
                                        view().flex_row().flex_wrap().items_center().gap_1p5().child(
                                            icon_text_button(
                                                Variant::Primary,
                                                Size::Sm,
                                                Icon::Globe,
                                                tr("app.canvas_share.publish_temporary_link"),
                                            )
                                            .on_press(move || publish_now())
                                            .nav_focus_in_trap(
                                                1,
                                                10,
                                                true,
                                                move || {
                                                    publish_nav();
                                                    true
                                                },
                                            ),
                                        ),
                                    )
                                    .child(
                                        label(
                                            Tr("app.canvas_share.uses_cloudflare_drop_via_the_cf_cli_auto"),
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
                                                tr("app.canvas_share.publishing"),
                                            )
                                            .disabled(|| true),
                                        ),
                                    )
                                    .child(
                                        label(
                                            Tr("app.canvas_share.uploading_standalone_snapshot_first_publ"),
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
                                        tr_string("app.canvas_share.live_for_60_minutes")
                                    } else {
                                        tr_args_string(
                                            "app.canvas_share.live_for_60_minutes_via_via",
                                            &[("via", &shared.runner)],
                                        )
                                    };
                                    let claim_btn = claim.filter(|u| crate::ui::is_safe_http_url(u)).map(|claim_url| {
                                        let claim_nav = claim_url.clone();
                                        icon_text_button(
                                            Variant::Soft,
                                            Size::Xs,
                                            Icon::External,
                                            tr("app.canvas_share.claim_on_cloudflare"),
                                        )
                                        .on_press(move || {
                                            if crate::ui::is_safe_http_url(&claim_url) {
                                                drop(open_url(claim_url.clone()));
                                            }
                                        })
                                        .nav_focus_in_trap(
                                            1,
                                            30,
                                            false,
                                            move || {
                                                if crate::ui::is_safe_http_url(&claim_nav) {
                                                    drop(open_url(claim_nav.clone()));
                                                }
                                                true
                                            },
                                        )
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
                                                        if copied_url.get() {
                                                            tr("common.copied")
                                                        } else {
                                                            tr("app.canvas_share.copy_link")
                                                        },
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
                                                    icon_text_button(
                                                        Variant::Default,
                                                        Size::Xs,
                                                        Icon::External,
                                                        tr("common.open"),
                                                    )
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
                                                    small_icon_button(Icon::Refresh, || {
                                                        tr("app.canvas_share.publish_again")
                                                    })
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
                                            button(Variant::Default, Size::Xs, Tr("common.try_again"))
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
                                                tr("app.canvas_share.export_standalone_html"),
                                            )
                                            .on_press(move || save_html_press(false))
                                            .nav_focus_in_trap(
                                                2,
                                                10,
                                                false,
                                                move || {
                                                    save_html_nav(false);
                                                    true
                                                },
                                            ),
                                        )
                                        .child(
                                            icon_text_button(
                                                Variant::Soft,
                                                Size::Sm,
                                                Icon::External,
                                                tr("app.canvas_share.export_open_cloudflare_drop"),
                                            )
                                            .on_press(move || open_drop_press(true))
                                            .nav_focus_in_trap(
                                                2,
                                                20,
                                                false,
                                                move || {
                                                    open_drop_nav(true);
                                                    true
                                                },
                                            ),
                                        ),
                                )
                                .child(
                                    label(tr("app.canvas_share.no_cli_needed"), Type::Micro)
                                        .text_color(|| theme().muted_foreground),
                                )
                                .child(dynamic(move || {
                                    exported.try_get().flatten().map(|snap| {
                                        let reveal_target = snap.path.clone();
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                label(
                                                    tr_args_string(
                                                        "app.canvas_share.saved_name",
                                                        &[("name", &snap.file_name)],
                                                    ),
                                                    Type::Micro,
                                                )
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .number_of_lines(1)
                                                .text_color(|| theme().muted_foreground),
                                            )
                                            .child(when(is_desktop, move || {
                                                let reveal_target = reveal_target.clone();
                                                let reveal_nav = reveal_target.clone();
                                                button(Variant::Ghost, Size::Xs, Tr("common.show"))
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
