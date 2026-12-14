use alton_proto::{HandedFile, Quote, SessionId};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::{Host, Saved, is_safe_os_open},
    keybindings::RemoteNavZone,
    stage::{Presentation, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    timeline::{self, is_picture},
    ui::{
        Icon, LineField, RemoteFocusable, STRONG, Shot, Size, Type, Variant, button, file_size, icon_of, label,
        listed as named_row, note, picture, pictures, small_icon_button, waiting,
    },
};

const COLUMN: f32 = 660.0;

fn summary_text(files: &[HandedFile]) -> SharedString {
    let all: u64 = files.iter().map(|file| file.bytes).sum();
    SharedString::from(match files.len() {
        0 => String::new(),
        1 => file_size(all),
        several => format!("{several} files \u{00b7} {}", file_size(all)),
    })
}

/// Handed and attached files list registered as a built-in [`Surface`] inside the Right Stage.
pub(in crate::screens) struct HandedFilesSurface {
    desk: Desk,
}

impl HandedFilesSurface {
    pub(in crate::screens) fn new(desk: Desk) -> Self {
        Self { desk }
    }
}

impl Surface for HandedFilesSurface {
    fn spec(&self) -> SurfaceSpec {
        let stage = self.desk.stage();
        SurfaceSpec {
            id: SurfaceId::files(),
            scope: SurfaceScope::Host,
            title: computed(move || {
                if stage.opened_handed_files().is_some_and(|(_, open)| open.attached) {
                    SharedString::from("Attached")
                } else {
                    SharedString::from("Files")
                }
            }),
            close_label: computed(move || {
                if stage.opened_handed_files().is_some_and(|(_, open)| open.attached) {
                    SharedString::from("Close attached files")
                } else {
                    SharedString::from("Close files")
                }
            }),
            icon: Icon::File,
            symbol: "doc.on.doc",
            min_width: 360.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || stage.opened_handed_files().is_some()),
            badge: computed(move || {
                let (_, open) = stage.opened_handed_files()?;
                let count = open.files.len();
                (count > 0).then_some(SurfaceBadge::Count(count))
            }),
        }
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let stage = self.desk.stage();
        let open = move || stage.opened_handed_files();
        let attached = move || open().is_some_and(|(_, open)| open.attached);
        let glyph = move || if attached() { Icon::Attach } else { Icon::File };
        let called = move || if attached() { SharedString::from("Attached") } else { SharedString::from("Files") };
        let of = move || -> SharedString { open().map(|(_, open)| summary_text(&open.files)).unwrap_or_default() };
        Some(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .pl_1p5()
                .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon_of(glyph, 13.0)))
                .child(label(called, Type::Meta).font_weight(STRONG).flex_shrink_0())
                .child(when(
                    move || !of().is_empty(),
                    move || {
                        label(of, Type::Micro)
                            .number_of_lines(1_u32)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .tabular_nums()
                            .text_color(|| theme().muted_foreground)
                    },
                ))
                .into_element(),
        )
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
                            let key = alton_client::asked_by(&file);
                            if !matches!(host.saved(&key), Some(Saved::At(_) | Saved::Saving)) {
                                host.save(&key);
                            }
                        }
                    };
                    crate::ui::icon_text_button(Variant::Soft, Size::Xs, Icon::Download, "Save all")
                        .on_press(save_all)
                        .remote_focus_scoped(RemoteNavZone::Stage, 0, 500, false, move || {
                            save_all();
                            true
                        })
                },
            )
            .into_element(),
        )
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let stage = self.desk.stage();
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
                    let key = stored(file.with_untracked(alton_client::asked_by));
                    let state = computed(move || host.saved(&key.get()));
                    let end = dynamic(move || {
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
                                        button(Variant::Soft, Size::Sm, "Open")
                                            .accessibility_label(move || {
                                                Some(SharedString::from(format!("Open {}", name.get())))
                                            })
                                            .on_press(move || host.open_saved(&key.get()))
                                            .remote_focus_scoped(RemoteNavZone::Stage, row_num, 10, false, move || {
                                                host.open_saved(&key.get());
                                                true
                                            }),
                                    )
                                    .child(
                                        small_icon_button(Icon::Folder, || "Show in folder".into())
                                            .accessibility_label(move || {
                                                Some(SharedString::from(format!("Show in folder {}", name.get())))
                                            })
                                            .on_press(move || host.show_saved(&key.get()))
                                            .remote_focus_scoped(RemoteNavZone::Stage, row_num, 20, false, move || {
                                                host.show_saved(&key.get());
                                                true
                                            }),
                                    )
                                    .into_element();
                            }
                            let says = match &state {
                                None => "Save",
                                Some(Saved::Saving) => return note("Saving\u{2026}").into_element(),
                                Some(Saved::At(_)) if phone => "Share",
                                Some(Saved::At(_)) => "Show in folder",
                                Some(Saved::Failed) => "Try again",
                            };
                            let saved = matches!(state, Some(Saved::At(_)));
                            let do_action = move || {
                                if saved {
                                    host.show_saved(&key.get());
                                } else {
                                    host.save(&key.get());
                                }
                            };
                            button(Variant::Soft, Size::Sm, says)
                                .accessibility_label(move || Some(SharedString::from(format!("{says} {}", name.get()))))
                                .on_press(do_action)
                                .remote_focus_scoped(RemoteNavZone::Stage, row_num, 10, false, move || {
                                    do_action();
                                    true
                                })
                                .into_element()
                        })
                    });
                    let under = move || {
                        let bytes = file_size(file.with(|file| file.bytes));
                        SharedString::from(match state.get() {
                            Some(Saved::At(place)) => {
                                let saved = place.file_name().map(|name| name.to_string_lossy().into_owned());
                                match saved.filter(|saved| *saved != name.get()) {
                                    Some(saved) => format!("{bytes} \u{00b7} saved as {saved}"),
                                    None => format!("{bytes} \u{00b7} saved"),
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
                                SharedString::from(file.with(|file| alton_client::address(&from, file)))
                            };
                            let look = move || {
                                let from = open().and_then(|open| open.from).unwrap_or_default();
                                let pictures: Vec<(SharedString, SharedString)> = files()
                                    .iter()
                                    .filter(|file| file.place.is_empty() && is_picture(&file.name))
                                    .map(|file| (file.name.clone().into(), alton_client::address(&from, file).into()))
                                    .collect();
                                let first =
                                    pictures.iter().position(|(known, _)| known.as_ref() == name.get()).unwrap_or(0);
                                host.show_pictures(pictures, first, None);
                            };
                            let shown = picture(address, move || SharedString::from(name.get()));
                            let pressed = crate::ui::pressable()
                                .accessibility_label(move || {
                                    Some(SharedString::from(format!("Look at {}", name.get())))
                                })
                                .on_press(look)
                                .remote_focus_scoped(RemoteNavZone::Stage, row_num, 0, false, move || {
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
                    if file.place.is_empty() { alton_client::asked_by(file) } else { file.place.clone() }
                };
                let waits = when(move || open().is_some_and(|open| open.from.is_none()), || waiting("Opening\u{2026}"));
                let called = if attached { "Attached" } else { "Files" };
                let rows = view()
                    .w_full()
                    .style_when(is_full, |s| s.max_w(px(COLUMN)).self_center().px_5().pt_3().pb_5())
                    .style_when(move || !is_full(), |s| s.px_3().py_2())
                    .child(each(files, known, file));
                let list_ref = element_ref();
                let seen_y = std::rc::Rc::new(std::cell::Cell::new(0.0_f32));
                let max_y = std::rc::Rc::new(std::cell::Cell::new(0.0_f32));
                if let Some(kb) = crate::keybindings::current_keybindings() {
                    let seen_scroll = std::rc::Rc::clone(&seen_y);
                    let max_scroll = std::rc::Rc::clone(&max_y);
                    kb.set_stage_scroll(move |delta: f32| {
                        let next = (seen_scroll.get() + delta).clamp(0.0, max_scroll.get());
                        seen_scroll.set(next);
                        list_ref.scroll_to(Point::new(px(0.0), px(next)), false);
                    });
                }
                let list = scroll()
                    .flex_1()
                    .min_h(px(0.0))
                    .label(called)
                    .element_ref(&list_ref)
                    .on_scroll(move |moved: &ScrollEvent| {
                        max_y.set((moved.content_size.height.0 - moved.size.height.0).max(0.0));
                        seen_y.set(moved.offset.y.0);
                    })
                    .child(rows);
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
    desk.ask_about(&host, &session, Quote::picture(&shot.name, &kept.unwrap_or_else(|| shot.src.to_string())));
    host.close_pictures();
    field.focus();
}

pub(super) fn looked_at(desk: Desk, host: Host, field: LineField) -> impl IntoElement {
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
