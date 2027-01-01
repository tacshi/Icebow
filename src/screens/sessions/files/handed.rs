use crate::i18n::{tr, tr_args, tr_args_string};
use icebow_proto::{HandedFile, Quote, SessionId};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::{Host, Saved, is_safe_os_open},
    keybindings::NavZone,
    stage::{Presentation, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    timeline::{self, is_picture},
    ui::{
        Icon, LineField, NavFocusable, STRONG, Shot, Size, Type, Variant, button, file_size, icon_of, label,
        listed as named_row, note, picture, pictures, small_icon_button, stage_scroll, waiting,
    },
};

const COLUMN: f32 = 660.0;

/// The files a session handed over or was given, hosted as a Right Stage [`Surface`] opened from
/// Results or the Command Palette.
pub(in crate::screens) struct HandedSurface {
    desk: Desk,
}

impl HandedSurface {
    pub(in crate::screens) fn new(desk: Desk) -> Self {
        Self { desk }
    }

    fn saveable_count(&self) -> usize {
        self.desk
            .stage()
            .opened_handed_files()
            .map_or(0, |(_, open)| open.files.iter().filter(|file| file.place.is_empty()).count())
    }
}

impl Surface for HandedSurface {
    fn spec(&self) -> SurfaceSpec {
        let stage = self.desk.stage();
        SurfaceSpec {
            id: SurfaceId::handed(),
            scope: SurfaceScope::Host,
            title: computed(move || {
                let attached = stage.opened_handed_files().is_some_and(|(_, open)| open.attached);
                if attached { tr("app.files_folder.attached") } else { tr("app.sessions_composer.handed") }
            }),
            close_label: computed(move || {
                let attached = stage.opened_handed_files().is_some_and(|(_, open)| open.attached);
                if attached {
                    tr("app.files_handed.close_attached_files")
                } else {
                    tr("app.files_handed.close_handed_files")
                }
            }),
            icon: Icon::File,
            symbol: "doc",
            min_width: 360.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || stage.opened_handed_files().is_some()),
            badge: computed(move || {
                let count = stage.opened_handed_files()?.1.files.len();
                (count > 0).then_some(SurfaceBadge::Count(count))
            }),
        }
    }

    fn tab_icon(&self) -> Option<std::rc::Rc<dyn Fn() -> Icon>> {
        let stage = self.desk.stage();
        Some(std::rc::Rc::new(move || {
            if stage.opened_handed_files().is_some_and(|(_, open)| open.attached) { Icon::Attach } else { Icon::File }
        }))
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let stage = self.desk.stage();
        let attached = move || stage.opened_handed_files().is_some_and(|(_, open)| open.attached);
        let glyph = move || if attached() { Icon::Attach } else { Icon::File };
        let name = move || {
            if attached() { tr("app.files_folder.attached") } else { tr("app.sessions_composer.handed") }
        };
        Some(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .pl_1p5()
                .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon_of(glyph, 13.0)))
                .child(label(name, Type::Meta).font_weight(STRONG).flex_shrink_0())
                .into_element(),
        )
    }

    fn header_tools_visible(&self, _ctx: SurfaceContext) -> bool {
        self.saveable_count() > 1
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let stage = self.desk.stage();
        let to_save = move || {
            stage
                .opened_handed_files()
                .map(|(_, open)| open.files.into_iter().filter(|file| file.place.is_empty()).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        Some(
            when(
                move || to_save().len() > 1,
                move || {
                    let save_all = move || {
                        let Some((host, _)) = untracked(|| stage.opened_handed_files()) else { return };
                        for file in untracked(to_save) {
                            let key = icebow_client::asked_by(&file);
                            if !matches!(host.saved(&key), Some(Saved::At(_) | Saved::Saving)) {
                                host.save(&key);
                            }
                        }
                    };
                    crate::ui::icon_text_button(
                        Variant::Soft,
                        Size::Xs,
                        Icon::Download,
                        tr("app.files_handed.save_all"),
                    )
                    .on_press(save_all)
                    .nav_focus_scoped(NavZone::Stage, 0, 500, false, move || {
                        save_all();
                        true
                    })
                },
            )
            .into_element(),
        )
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let stage = desk.stage();
        let is_full = move || ctx.presentation.get() == Presentation::Full;
        let current = computed(move || {
            let (host, open) = stage.opened_handed_files()?;
            Some((host.place().home().clone(), open.session, open.attached, host))
        });
        let identity = computed(move || current.get().map(|(home, session, attached, _)| (home, session, attached)));
        dynamic(move || {
            let _ = identity.get();
            let Some((_, _, attached, host)) = current.get_untracked() else {
                return view().into_element();
            };
            untracked(|| {
                let session = current.get_untracked().map(|(_, session, _, _)| session);
                let open = move || host.files();
                let files = move || open().map(|open| open.files).unwrap_or_default();
                let phone = cfg!(any(target_os = "ios", target_os = "android"));
                let file = move |file: ReadSignal<HandedFile>, idx: ReadSignal<usize>| {
                    let row_num = (1 + idx.get_untracked()).min(u8::MAX as usize) as u8;
                    let name = stored(file.with_untracked(|file| file.name.clone()));
                    let place = file.with_untracked(|file| file.place.clone());
                    if !place.is_empty() {
                        let named = move || SharedString::from(name.get());
                        return named_row(Icon::Folder, named, SharedString::from(place), || false, None::<View>)
                            .into_element();
                    }
                    let key = stored(file.with_untracked(icebow_client::asked_by));
                    let video_quote = (attached && crate::timeline::is_video(&name.get())).then(|| {
                        let quote = file.with_untracked(|f| Quote::picture(&f.name, &f.in_words()));
                        let session = session.clone();
                        small_icon_button(Icon::Quote, || tr("sessions.turn.prose.quote"))
                            .accessibility_label(move || {
                                Some(SharedString::from(format!("{}: {}", tr("sessions.turn.prose.quote"), name.get())))
                            })
                            .on_press(move || {
                                let Some(session) = session.as_ref() else { return };
                                match desk.main_chat_of(host, session) {
                                    Ok((target_host, target_session)) => {
                                        desk.ask_about(&target_host, &target_session, quote.clone());
                                        desk.stage().reveal_main_composer();
                                    }
                                    Err(why) => host.say(why),
                                }
                            })
                    });
                    let state = computed(move || host.saved(&key.get()));
                    let end = view().flex_row().items_center().gap_1p5().child(video_quote).child(dynamic(move || {
                        let state = state.get();
                        untracked(|| {
                            if let Some(Saved::At(ref place)) = state
                                && !phone
                                && is_desktop()
                                && is_safe_os_open(place)
                            {
                                return view()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        small_icon_button(Icon::External, || tr("common.open"))
                                            .accessibility_label(move || {
                                                Some(tr_args("app.files_handed.open_name", &[("name", &name.get())]))
                                            })
                                            .on_press(move || host.open_saved(&key.get()))
                                            .nav_focus_scoped(NavZone::Stage, row_num, 10, false, move || {
                                                host.open_saved(&key.get());
                                                true
                                            }),
                                    )
                                    .child(
                                        small_icon_button(Icon::Folder, || tr("app.files_handed.show_in_folder"))
                                            .accessibility_label(move || {
                                                Some(tr_args(
                                                    "app.files_handed.show_in_folder_name",
                                                    &[("name", &name.get())],
                                                ))
                                            })
                                            .on_press(move || host.show_saved(&key.get()))
                                            .nav_focus_scoped(NavZone::Stage, row_num, 20, false, move || {
                                                host.show_saved(&key.get());
                                                true
                                            }),
                                    )
                                    .into_element();
                            }
                            let says = match &state {
                                None => tr("common.save"),
                                Some(Saved::Saving) => return note(tr("common.saving")).into_element(),
                                Some(Saved::At(_)) if phone => tr("app.files_handed.share"),
                                Some(Saved::At(_)) => tr("app.files_handed.show_in_folder"),
                                Some(Saved::Failed) => tr("common.try_again"),
                            };
                            let saved = matches!(state, Some(Saved::At(_)));
                            let do_action = move || {
                                if saved {
                                    host.show_saved(&key.get());
                                } else {
                                    host.save(&key.get());
                                }
                            };
                            button(Variant::Soft, Size::Sm, says.clone())
                                .accessibility_label({
                                    let says = says.clone();
                                    move || Some(SharedString::from(format!("{says} {}", name.get())))
                                })
                                .on_press(do_action)
                                .nav_focus_scoped(NavZone::Stage, row_num, 10, false, move || {
                                    do_action();
                                    true
                                })
                                .into_element()
                        })
                    }));
                    let under = move || {
                        let bytes = file_size(file.with(|file| file.bytes));
                        SharedString::from(match state.get() {
                            Some(Saved::At(place)) => {
                                let saved = place.file_name().map(|name| name.to_string_lossy().into_owned());
                                match saved.filter(|saved| *saved != name.get()) {
                                    Some(saved) => tr_args_string(
                                        "app.files_handed.bytes_saved_as_saved",
                                        &[("bytes", &bytes), ("saved", &saved)],
                                    ),
                                    None => tr_args_string("app.files_handed.bytes_saved", &[("bytes", &bytes)]),
                                }
                            }
                            _ => bytes,
                        })
                    };
                    let kept = move || matches!(state.get(), Some(Saved::At(_)));
                    let glyph = match Icon::of_file(&name.get()) {
                        Icon::File if attached => Icon::Attach,
                        glyph => glyph,
                    };
                    let named = named_row(glyph, move || SharedString::from(name.get()), under, kept, end);
                    let shown = when(
                        move || is_picture(&name.get()) && open().is_some_and(|open| open.from.is_some()),
                        move || {
                            let address = move || {
                                let from = open().and_then(|open| open.from).unwrap_or_default();
                                SharedString::from(file.with(|file| icebow_client::address(&from, file)))
                            };
                            let look = move || {
                                let from = open().and_then(|open| open.from).unwrap_or_default();
                                let target_url = file.with(|file| icebow_client::address(&from, file));
                                let pictures: Vec<(SharedString, SharedString)> = files()
                                    .iter()
                                    .filter(|file| file.place.is_empty() && is_picture(&file.name))
                                    .map(|file| (file.name.clone().into(), icebow_client::address(&from, file).into()))
                                    .collect();
                                let first =
                                    pictures.iter().position(|(_, url)| url.as_ref() == target_url).unwrap_or(0);
                                host.show_pictures(pictures, first, None);
                            };
                            let shown = picture(address, move || SharedString::from(name.get()));
                            let pressed = crate::ui::pressable()
                                .accessibility_label(move || {
                                    Some(tr_args("app.files_handed.look_at_name", &[("name", &name.get())]))
                                })
                                .on_press(look)
                                .nav_focus_scoped(NavZone::Stage, row_num, 0, false, move || {
                                    look();
                                    true
                                })
                                .child(shown);
                            view().pb_2().child(pressed)
                        },
                    );
                    view().child(named).child(shown).into_element()
                };
                let known = |file: &HandedFile| {
                    if file.place.is_empty() { icebow_client::asked_by(file) } else { file.place.clone() }
                };
                let waits = when(
                    move || open().is_some_and(|open| open.from.is_none()),
                    || waiting(tr("app.sessions_feed.opening")),
                );
                let called = if attached { tr("app.files_folder.attached") } else { tr("app.files_handed.files") };
                let rows = view()
                    .w_full()
                    .style_when(is_full, |s| s.max_w(px(COLUMN)).self_center().px_5().pt_3().pb_5())
                    .style_when(move || !is_full(), |s| s.px_3().py_2())
                    .child(each(files, known, file));
                let list = stage_scroll().label(called).child(rows);
                view()
                    .flex_1()
                    .min_h(px(0.0))
                    .relative()
                    .test_id("handed-files")
                    .child(list)
                    .child(waits)
                    .into_element()
            })
        })
        .into_element()
    }
}

/// Quotes the picture `shot`, from the conversation of `session`, in what is said next there,
/// pointed at where the host keeps it when it is one the host keeps, and puts the pictures away.
fn quote_picture(desk: Desk, host: Host, session: SessionId, shot: Shot, field: LineField) {
    let kept = host.attached_from(&session).and_then(|from| timeline::kept_at(&from, &shot.src));
    let quote = Quote::picture(&shot.name, &kept.unwrap_or_else(|| shot.src.to_string()));
    let (target_host, target_session) = match desk.main_chat_of(host, &session) {
        Ok(main) => main,
        Err(why) => return host.say(why),
    };
    desk.ask_about(&target_host, &target_session, quote);
    host.close_pictures();
    desk.stage().reveal_main_composer();
    field.focus();
}

pub(in crate::screens::sessions) fn looked_at(desk: Desk, host: Host, field: LineField) -> impl IntoElement {
    when(
        move || host.pictures().is_some(),
        move || {
            let (first, said_in) = host.pictures().map_or((0, None), |shown| (shown.first, shown.said_in));
            let all = move || {
                let shown = host.pictures().map(|shown| shown.all).unwrap_or_default();
                shown.into_iter().map(|(name, src)| Shot { name, src }).collect::<Vec<_>>()
            };
            pictures(
                all,
                first,
                move |shot, on_copied| host.copy_picture(shot.src, on_copied),
                move |shot, on_saved| host.save_picture(shot.name, shot.src, on_saved),
                said_in.map(|session| move |shot| quote_picture(desk, host, session.clone(), shot, field)),
                move || host.close_pictures(),
            )
        },
    )
}
