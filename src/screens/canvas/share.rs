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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) enum AccountsState {
    #[default]
    Idle,
    Loading,
    Loaded(Vec<CloudflareAccount>),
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

/// Lists Cloudflare accounts accessible to the host's connected Cloudflare credential.
pub(super) fn fetch_cloudflare_accounts(
    host: Host,
    on_done: impl FnOnce(Result<Vec<CloudflareAccount>, String>) + 'static,
) {
    let asker = host.asker();
    spawn(async move {
        let reply = async {
            let raw = asker.answer(Call::CanvasShareAccounts {}, Duration::from_secs(20)).await?;
            serde_json::from_value::<Vec<CloudflareAccount>>(raw)
                .map_err(|why| tr_args_string("app.canvas_share.unexpected_response_from_host_why", &[("why", &why)]))
        }
        .await;
        on_done(reply);
    });
}

/// Publishes a standalone snapshot of a Canvas to the host's connected Cloudflare account via
/// `icebowd`, invoking `on_done` on the UI thread when finished.
pub(super) fn share_canvas(
    host: Host,
    scope: CanvasScope,
    producer: String,
    id: String,
    theme: Value,
    account_id: Option<String>,
    on_done: impl FnOnce(Result<CanvasShareResult, String>) + 'static,
) {
    let asker = host.asker();
    let call = Call::CanvasShare { session: scope.session_id().cloned(), producer, id, theme: Some(theme), account_id };
    spawn(async move {
        let reply = async {
            let raw = asker.answer(call, Duration::from_secs(95)).await?;
            serde_json::from_value::<CanvasShareResult>(raw)
                .map_err(|why| tr_args_string("app.canvas_share.unexpected_response_from_host_why", &[("why", &why)]))
        }
        .await;
        on_done(reply);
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
    if IN_BROWSER {
        let file_name = canvas_html_file_name(&preferred_name);
        // The browser reads what it downloads when it gets to it, which may be after it asked the
        // person, so the page holds the last one, and lets go of the one before: it has only so much
        // memory.
        let folder = Path::new("exported");
        files::forget(folder);
        let place = folder.join(&file_name);
        let outcome = files::keep(&place, html.as_bytes(), Lasts::ForNow)
            .map_err(|why| tr_args_string("app.canvas_share.could_not_save_canvas_html_why", &[("why", &why)]));
        match &outcome {
            Ok(()) => files::download(&files::about(&place).map(|about| about.shown).unwrap_or_default(), &file_name),
            Err(why) => host.say(why.clone()),
        }
        if open_drop && outcome.is_ok() {
            drop(open_url("https://www.cloudflare.com/drop/"));
            host.say(tr_args_string(
                "app.canvas_share.saved_file_name_drag_it_onto_cloudflare",
                &[("file_name", &file_name)],
            ));
        }
        return on_done(outcome.map(|()| (place, file_name)));
    }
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

pub(super) type PublishRunner = Rc<dyn Fn(Option<String>, Box<dyn FnOnce(Result<CanvasShareResult, String>)>)>;

pub(super) struct ShareDrawerProps {
    pub(super) owner: Owner,
    pub(super) open: Signal<bool>,
    pub(super) state: Signal<ShareState>,
    pub(super) exported: Signal<Option<ExportedSnapshot>>,
    pub(super) copied_url: Signal<bool>,
    pub(super) copied_flash: Duration,
    pub(super) is_plugin_canvas: bool,
    pub(super) cloudflare_connected: Rc<dyn Fn() -> bool>,
    pub(super) accounts: Signal<AccountsState>,
    pub(super) selected_account: Signal<Option<String>>,
    pub(super) reload_accounts: Rc<dyn Fn()>,
    pub(super) connect_cloudflare: Option<Rc<dyn Fn()>>,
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
        cloudflare_connected,
        accounts,
        selected_account,
        reload_accounts,
        connect_cloudflare,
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
        let chosen_account = untracked(|| selected_account.try_get()).flatten();
        if !state.try_set(ShareState::Publishing) {
            return;
        }
        let _ = copied_url.try_set(false);
        let publish = Rc::clone(&publish);
        let on_published = Rc::clone(&on_published);
        owner.run(move || {
            publish(
                chosen_account,
                Box::new(move |outcome| match outcome {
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
                }),
            );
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
            let cf_connected = Rc::clone(&cloudflare_connected);
            let reload_cf_accounts = Rc::clone(&reload_accounts);
            let connect_cf = connect_cloudflare.clone();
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
                    let cf_connected = Rc::clone(&cf_connected);
                    let reload_cf_accounts = Rc::clone(&reload_cf_accounts);
                    let connect_cf = connect_cf.clone();
                    let save_html_press = Rc::clone(&save_html_action);
                    let save_html_nav = Rc::clone(&save_html_action);
                    let open_drop_press = Rc::clone(&open_drop_action);
                    let open_drop_nav = Rc::clone(&open_drop_action);
                    view()
                        .w_full()
                        .px_3()
                        .py_2p5()
                        .gap_2()
                        .bg(crate::ui::paint::CARD)
                        .border_b_1()
                        .border_color(crate::ui::paint::BORDER)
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
                                            .text_color(crate::ui::paint::MUTED_FG),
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
                                    .text_color(crate::ui::paint::MUTED_FG)
                            },
                        ))
                        .child(dynamic(move || {
                            let publish_now = Rc::clone(&publish_action);
                            let publish_nav = Rc::clone(&publish_action);
                            let retry_now = Rc::clone(&publish_action);
                            let retry_nav = Rc::clone(&publish_action);
                            let republish_now = Rc::clone(&publish_action);
                            let republish_nav = Rc::clone(&publish_action);
                            let reload_now = Rc::clone(&reload_cf_accounts);
                            let reload_nav = Rc::clone(&reload_cf_accounts);
                            let connected = cf_connected();
                            let connect_idle = connect_cf.clone();
                            let connect_failed = connect_cf.clone();
                            match state.try_get().unwrap_or(ShareState::Idle) {
                                ShareState::Idle if connected => {
                                    let acc_state = accounts.try_get().unwrap_or(AccountsState::Idle);
                                    let chosen_id = selected_account.try_get().flatten();
                                    match acc_state {
                                        AccountsState::Loading => view()
                                            .gap_1()
                                            .child(
                                                view().flex_row().flex_wrap().items_center().gap_1p5().child(
                                                    icon_text_button(
                                                        Variant::Primary,
                                                        Size::Sm,
                                                        Icon::Globe,
                                                        tr("app.canvas_share.publish_to_cloudflare"),
                                                    )
                                                    .disabled(|| true),
                                                ),
                                            )
                                            .child(
                                                label(Tr("app.canvas_share.loading_cloudflare_accounts"), Type::Micro)
                                                    .text_color(crate::ui::paint::MUTED_FG),
                                            )
                                            .into_element(),
                                        AccountsState::Failed(why) => {
                                            let connect_btn =
                                                connect_idle.map(|open_cf| {
                                                    let open_nav = Rc::clone(&open_cf);
                                                    button(
                                                        Variant::Soft,
                                                        Size::Xs,
                                                        Tr("app.canvas_share.connect_cloudflare"),
                                                    )
                                                    .on_press(move || open_cf())
                                                    .nav_focus_in_trap(1, 20, false, move || {
                                                        open_nav();
                                                        true
                                                    })
                                                });
                                            view()
                                                .gap_1p5()
                                                .p_2()
                                                .rounded(crate::ui::paint::CORNER_SM)
                                                .border_1()
                                                .border_color(|| theme().destructive.opacity(0.35))
                                                .bg(|| theme().destructive.opacity(0.06))
                                                .child(label(why, Type::Meta).text_color(crate::ui::paint::DESTRUCTIVE))
                                                .child(
                                                    view()
                                                        .flex_row()
                                                        .flex_wrap()
                                                        .items_center()
                                                        .gap_1p5()
                                                        .child(
                                                            button(Variant::Default, Size::Xs, Tr("common.try_again"))
                                                                .on_press(move || reload_now())
                                                                .nav_focus_in_trap(1, 10, true, move || {
                                                                    reload_nav();
                                                                    true
                                                                }),
                                                        )
                                                        .child(connect_btn),
                                                )
                                                .into_element()
                                        }
                                        AccountsState::Loaded(list) if list.is_empty() => {
                                            let connect_btn =
                                                connect_idle.map(|open_cf| {
                                                    let open_nav = Rc::clone(&open_cf);
                                                    button(
                                                        Variant::Primary,
                                                        Size::Sm,
                                                        Tr("app.canvas_share.connect_cloudflare"),
                                                    )
                                                    .on_press(move || open_cf())
                                                    .nav_focus_in_trap(1, 10, true, move || {
                                                        open_nav();
                                                        true
                                                    })
                                                });
                                            view()
                                                .gap_1p5()
                                                .child(
                                                    label(Tr("app.canvas_share.no_cloudflare_accounts"), Type::Meta)
                                                        .text_color(crate::ui::paint::MUTED_FG),
                                                )
                                                .child(connect_btn)
                                                .into_element()
                                        }
                                        AccountsState::Loaded(list) => {
                                            let multi = list.len() > 1;
                                            let chosen_name = chosen_id.as_deref().and_then(|id| {
                                                list.iter().find(|a| a.id == id).map(|a| a.name.clone())
                                            });
                                            let can_publish = !multi || chosen_name.is_some();
                                            let mut box_view = view().gap_1p5();
                                            if multi {
                                                let mut picker = view().flex_row().flex_wrap().items_center().gap_1();
                                                for (idx, acc) in list.iter().enumerate() {
                                                    let is_picked = chosen_id.as_deref() == Some(acc.id.as_str());
                                                    let id_press = acc.id.clone();
                                                    let id_nav = acc.id.clone();
                                                    let btn = if is_picked {
                                                        icon_text_button(
                                                            Variant::Primary,
                                                            Size::Xs,
                                                            Icon::Check,
                                                            SharedString::from(acc.name.clone()),
                                                        )
                                                    } else {
                                                        button(
                                                            Variant::Default,
                                                            Size::Xs,
                                                            SharedString::from(acc.name.clone()),
                                                        )
                                                    }
                                                    .on_press(move || {
                                                        let _ = selected_account.try_set(Some(id_press.clone()));
                                                    })
                                                    .nav_focus_in_trap(
                                                        1,
                                                        10 + idx as u16,
                                                        idx == 0 && chosen_id.is_none(),
                                                        move || {
                                                            let _ = selected_account.try_set(Some(id_nav.clone()));
                                                            true
                                                        },
                                                    );
                                                    picker = picker.child(btn);
                                                }
                                                box_view = box_view.child(
                                                    view()
                                                        .gap_1()
                                                        .child(
                                                            label(
                                                                Tr("app.canvas_share.choose_cloudflare_account"),
                                                                Type::Micro,
                                                            )
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(crate::ui::paint::MUTED_FG),
                                                        )
                                                        .child(picker),
                                                );
                                            }
                                            let note_text = match chosen_name
                                                .or_else(|| (list.len() == 1).then(|| list[0].name.clone()))
                                            {
                                                Some(name) => tr_args_string(
                                                    "app.canvas_share.publishes_to_account_permanent",
                                                    &[("account", &name)],
                                                ),
                                                None => tr_string("app.canvas_share.select_account_to_publish"),
                                            };
                                            box_view
                                                .child(
                                                    view().flex_row().flex_wrap().items_center().gap_1p5().child(
                                                        icon_text_button(
                                                            Variant::Primary,
                                                            Size::Sm,
                                                            Icon::Globe,
                                                            tr("app.canvas_share.publish_to_cloudflare"),
                                                        )
                                                        .disabled(move || !can_publish)
                                                        .on_press(move || {
                                                            if can_publish {
                                                                publish_now();
                                                            }
                                                        })
                                                        .nav_focus_in_trap(
                                                            1,
                                                            50,
                                                            !multi || chosen_id.is_some(),
                                                            move || {
                                                                if can_publish {
                                                                    publish_nav();
                                                                }
                                                                true
                                                            },
                                                        ),
                                                    ),
                                                )
                                                .child(
                                                    label(note_text, Type::Micro)
                                                        .text_color(crate::ui::paint::MUTED_FG),
                                                )
                                                .into_element()
                                        }
                                        AccountsState::Idle => view()
                                            .gap_1()
                                            .child(
                                                view().flex_row().flex_wrap().items_center().gap_1p5().child(
                                                    icon_text_button(
                                                        Variant::Primary,
                                                        Size::Sm,
                                                        Icon::Globe,
                                                        tr("app.canvas_share.publish_to_cloudflare"),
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
                                                    Tr("app.canvas_share.uses_connected_cloudflare_account"),
                                                    Type::Micro,
                                                )
                                                .text_color(crate::ui::paint::MUTED_FG),
                                            )
                                            .into_element(),
                                    }
                                }
                                ShareState::Idle => {
                                    let connect_press = connect_idle.clone();
                                    let connect_nav = connect_idle.clone();
                                    let can_connect = connect_idle.is_some();
                                    view()
                                        .gap_1()
                                        .child(
                                            view().flex_row().flex_wrap().items_center().gap_1p5().child(
                                                icon_text_button(
                                                    Variant::Primary,
                                                    Size::Sm,
                                                    Icon::Globe,
                                                    tr("app.canvas_share.connect_cloudflare"),
                                                )
                                                .disabled(move || !can_connect)
                                                .on_press(move || {
                                                    if let Some(open_cf) = &connect_press {
                                                        open_cf();
                                                    }
                                                })
                                                .nav_focus_in_trap(
                                                    1,
                                                    10,
                                                    true,
                                                    move || {
                                                        if let Some(open_cf) = &connect_nav {
                                                            open_cf();
                                                        }
                                                        true
                                                    },
                                                ),
                                            ),
                                        )
                                        .child(
                                            label(Tr("app.canvas_share.connect_cloudflare_hint"), Type::Micro)
                                                .text_color(crate::ui::paint::MUTED_FG),
                                        )
                                        .into_element()
                                }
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
                                        .text_color(crate::ui::paint::MUTED_FG),
                                    )
                                    .into_element(),
                                ShareState::Published(shared) => {
                                    let live_url = shared.url.clone();
                                    let copy_live = shared.url.clone();
                                    let copy_live_nav = shared.url.clone();
                                    let open_live = shared.url.clone();
                                    let open_live_nav = shared.url.clone();
                                    let meta = if shared.account_name.is_empty() {
                                        tr_string("app.canvas_share.published_to_cloudflare_account")
                                    } else {
                                        tr_args_string(
                                            "app.canvas_share.published_to_account_permanent",
                                            &[("account", &shared.account_name)],
                                        )
                                    };
                                    view()
                                        .gap_1p5()
                                        .p_2()
                                        .rounded(crate::ui::paint::CORNER_SM)
                                        .border_1()
                                        .border_color(crate::ui::paint::BORDER)
                                        .bg(|| theme().muted.opacity(0.45))
                                        .child(
                                            mono(live_url, Type::Micro)
                                                .number_of_lines(1)
                                                .text_color(crate::ui::paint::FOREGROUND),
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
                                        .child(label(meta, Type::Micro).text_color(crate::ui::paint::MUTED_FG))
                                        .into_element()
                                }
                                ShareState::Failed(why) => {
                                    let reconnect_btn = connect_failed.map(|open_cf| {
                                        let open_nav = Rc::clone(&open_cf);
                                        button(Variant::Soft, Size::Xs, Tr("app.canvas_share.connect_cloudflare"))
                                            .on_press(move || open_cf())
                                            .nav_focus_in_trap(1, 20, false, move || {
                                                open_nav();
                                                true
                                            })
                                    });
                                    view()
                                        .gap_1p5()
                                        .p_2()
                                        .rounded(crate::ui::paint::CORNER_SM)
                                        .border_1()
                                        .border_color(|| theme().destructive.opacity(0.35))
                                        .bg(|| theme().destructive.opacity(0.06))
                                        .child(label(why, Type::Meta).text_color(crate::ui::paint::DESTRUCTIVE))
                                        .child(
                                            view()
                                                .flex_row()
                                                .flex_wrap()
                                                .items_center()
                                                .gap_1p5()
                                                .child(
                                                    button(Variant::Default, Size::Xs, Tr("common.try_again"))
                                                        .on_press(move || retry_now())
                                                        .nav_focus_in_trap(1, 10, true, move || {
                                                            retry_nav();
                                                            true
                                                        }),
                                                )
                                                .child(reconnect_btn),
                                        )
                                        .into_element()
                                }
                            }
                        }))
                        .child(view().h(px(1.0)).w_full().bg(crate::ui::paint::BORDER))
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
                                        .text_color(crate::ui::paint::MUTED_FG),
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
                                                .text_color(crate::ui::paint::MUTED_FG),
                                            )
                                            .child(when(on_a_computer, move || {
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
