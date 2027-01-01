use crate::i18n::l;
use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use std::rc::Rc;

use icebow_proto::{Call, Key, PasswordAsk};
use nsh_base::{MenuButtonItem, PopoverEvent, popover};
use nsh_core::{
    desktop::WindowMode,
    element::{desktop::current_window, watch_measure},
    prelude::*,
};

use crate::{
    desk::Desk,
    host::Host,
    keybindings::{NavMode, NavZone, focus_scope},
    looking::Looking,
    ui::{
        FoldPosture, Icon, NavFocusable, ScreenAction, ScreenInputMode, Size, Type, Variant, animate_popover, button,
        check_option, filling_with_deck, fold_posture, icon_button, icon_of, label, picker_button, result_frame_with,
        screen_picture, screen_picture_with_scroll, secret_field, secret_field_with_focus, small_icon_button,
        system_menu, waiting_foot_icon_button, waiting_icon_button,
    },
    unlock,
};

mod controls;
mod dialog;
mod face_id;

use controls::{
    ROW_HEIGHT, RemoteControls, clipboard_control, clipboard_status_pill, controls_guide_button, handle_screen_action,
    mobile_guide_overlay, mobile_keyboard_bar, mobile_thumb_hud, mobile_thumb_hud_docked, plain_press,
    quick_keys_strip, shortcuts_control, zoom_reset_pill,
};
use face_id::FaceId;
pub(super) use face_id::{PasswordAnswer, face_id, password_answer};

/// Connected remote computers whose screen can be viewed right now.
pub(crate) fn screen_hosts(desk: Desk) -> Vec<Host> {
    desk.hosts().into_iter().filter(|host| host.elsewhere() && host.connected() && host.shows_screen()).collect()
}

/// Whether any reachable remote computer's system is currently asking on its screen.
pub(crate) fn any_asking(desk: Desk) -> bool {
    screen_hosts(desk).into_iter().any(|host| host.asking())
}

/// The computer whose screen is currently open, if any.
pub(crate) fn active_host(desk: Desk) -> Option<Host> {
    desk.hosts().into_iter().find(|host| host.looking().is_some())
}

/// Opens `target`'s screen, closing any other open screen viewer first.
pub(crate) fn look_at(desk: Desk, target: Host) {
    for host in untracked(|| desk.hosts()) {
        if host != target && untracked(|| host.looking().is_some()) {
            host.stop_looking();
        }
    }
    target.look_at_screen();
}

/// Closes any open screen viewer across all hosts.
pub(crate) fn stop_all(desk: Desk) {
    for host in untracked(|| desk.hosts()) {
        if untracked(|| host.looking().is_some()) {
            host.stop_looking();
        }
    }
}

/// Label for the button that opens the list of remote computers' screens.
pub(crate) fn list_name(desk: Desk) -> SharedString {
    if let Some(host) = screen_hosts(desk).into_iter().find(Host::asking) {
        view_name(host)
    } else {
        tr("app.screens_looking.view_a_computers_screen")
    }
}

/// What a button or command that opens `host`'s screen is called.
pub(crate) fn view_name(host: Host) -> SharedString {
    let name = host.computer_name();
    if host.asking() {
        tr_args("app.screens_looking.view_names_screen_asking", &[("name", &name)])
    } else {
        tr_args("app.screens_looking.view_names_screen", &[("name", &name)])
    }
}

/// Menu label for a single host in a system menu.
pub(crate) fn host_action_name(host: Host) -> SharedString {
    let name = host.computer_name();
    if host.asking() { format!("{name} ({})", tr("app.screens_looking.asking")).into() } else { name }
}

/// Shared host list rendered inside the [`list_button`] popover and the in-viewer host switcher,
/// with its rows in the keyboard's `zone`.
fn host_list(
    desk: Desk,
    active: Option<Host>,
    listed: Signal<bool>,
    zone: NavZone,
) -> impl Fn() -> AnyElement + Clone + 'static {
    move || {
        let computers = move || screen_hosts(desk);
        let row = move |host: ReadSignal<Host>, idx: ReadSignal<usize>| {
            let host = host.get_untracked();
            let chosen = active.is_some_and(|current| current == host);
            let name = move || host.computer_name();
            let asking = move || host.asking();
            let spoken = move || {
                if asking() {
                    tr_args("app.screens_looking.name_its_system_is_asking", &[("name", &name())])
                } else {
                    name()
                }
            };
            let row_num = idx.get_untracked().min(u8::MAX as usize) as u8;
            let pick_host = move || {
                listed.set(false);
                look_at(desk, host);
            };
            crate::ui::pressable()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .h(px(ROW_HEIGHT))
                .rounded(crate::ui::paint::CORNER_SM)
                .hover(|s| s.bg(crate::ui::paint::MUTED))
                .test_id(&format!("look-at-screen-{}", host.key()))
                .accessibility_label(move || Some(spoken()))
                .on_press(pick_host)
                .nav_focus_scoped(zone, row_num, 0, chosen || row_num == 0, move || {
                    pick_host();
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.nav().set_mode(NavMode::Session);
                    }
                    true
                })
                .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::Screen, 13.0)))
                .child(label(name, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1))
                .child(when(asking, move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(view().size(px(6.0)).rounded_full().bg(crate::ui::paint::ATTENTION))
                        .child(
                            label(Tr("app.screens_looking.asking"), Type::Micro)
                                .text_color(crate::ui::paint::ATTENTION),
                        )
                }))
                .child(when(
                    move || chosen,
                    || view().text_color(crate::ui::paint::FOREGROUND).child(icon_of(|| Icon::Check, 13.0)),
                ))
        };
        focus_scope(
            zone,
            move || listed.get(),
            true,
            Some(Rc::new(move || {
                listed.set(false);
                true
            })),
            move || {
                view()
                    .w(px(236.0))
                    .p_1p5()
                    .gap_0p5()
                    .rounded(crate::ui::paint::CORNER_LG)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::POPOVER)
                    .text_color(crate::ui::paint::POPOVER_FG)
                    .shadow_lg()
                    .child(
                        label(Tr("app.screens_looking.screen"), Type::Meta)
                            .px_2()
                            .py_1()
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(each(computers, |host: &Host| host.key(), row))
            },
        )
    }
}

/// Where a desktop [`list_button`] stands.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListPlace {
    /// The bottom corner of the sidebar, beside Settings.
    Foot,
    /// The top bar of a window too narrow for the sidebar.
    Bar,
}

/// The desktop button that lists every remote computer whose screen can be viewed, there only
/// while there is one. It always lists them, so that a press never connects by surprise.
pub(crate) fn list_button(desk: Desk, place: ListPlace) -> impl IntoElement {
    let any = computed(move || !screen_hosts(desk).is_empty());
    when(
        move || any.get(),
        move || {
            let listed = signal(false);
            let name = move || list_name(desk);
            let asking = move || any_asking(desk);
            let (trigger, zone, row, order, placement, align) = match place {
                ListPlace::Foot => (
                    waiting_foot_icon_button(Icon::Screen, name, asking),
                    NavZone::Sidebar,
                    30,
                    22,
                    Placement::Top,
                    Align::Start,
                ),
                ListPlace::Bar => (
                    waiting_icon_button(Icon::Screen, name, asking),
                    NavZone::Session,
                    0,
                    720,
                    Placement::Bottom,
                    Align::End,
                ),
            };
            let trigger = trigger.test_id("list-screens").selected(move || listed.get()).nav_focus_scoped(
                zone,
                row,
                order,
                false,
                move || {
                    listed.update(|now| *now = !*now);
                    true
                },
            );
            animate_popover(
                popover()
                    .open(move || Some(listed.get()))
                    .on_open_change(move |event: &PopoverEvent| {
                        if let PopoverEvent::OpenChange(open, _) = event {
                            listed.set(*open);
                        }
                    })
                    .placement(placement)
                    .align(align)
                    .offset(px(6.0))
                    .margin(px(8.0))
                    .trigger(trigger)
                    .child(dynamic(host_list(desk, None, listed, zone))),
                placement,
                align,
            )
        },
    )
}

/// Status dot (when the computer's system is asking) or computer icon for the header host badge.
fn host_glyph(active: Host) -> impl IntoElement {
    let active_asking = move || active.asking();
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .child(when(active_asking, || view().size(px(6.0)).rounded_full().bg(crate::ui::paint::ATTENTION)))
        .child(when(
            move || !active_asking(),
            || view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::Computer, 14.0)),
        ))
}

/// Computer identity in the Screen viewer header: an interactive switcher when 2+ remote hosts
/// are connected, or a quiet non-interactive label when only one remote host is connected.
fn host_control(desk: Desk, active: Host) -> impl IntoElement {
    let many = move || screen_hosts(desk).len() > 1;
    let active_name = move || active.computer_name();
    let single = when(
        move || !many(),
        move || {
            let badge = view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .min_w(px(0.0))
                .flex_shrink(1.0)
                .test_id("screen-host-name")
                .child(host_glyph(active))
                .child(
                    label(active_name, Type::Step)
                        .font_weight(FontWeight::MEDIUM)
                        .min_w(px(0.0))
                        .flex_shrink(1.0)
                        .number_of_lines(1)
                        .text_color(crate::ui::paint::FOREGROUND),
                );
            if is_desktop() { badge.max_w(px(220.0)) } else { badge }
        },
    );
    let switcher = when(many, move || {
        let listed = signal(false);
        let trigger = picker_button(move || listed.get())
            .test_id("switch-screen-host")
            .accessibility_label(move || {
                Some(tr_args("app.screens_looking.screen_computer_name", &[("name", &active_name())]))
            })
            .child(host_glyph(active))
            .child(
                label(active_name, Type::Step)
                    .font_weight(FontWeight::MEDIUM)
                    .min_w(px(0.0))
                    .flex_shrink(1.0)
                    .number_of_lines(1),
            )
            .child(
                view()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .child(icon_of(|| Icon::ChevronDown, 13.0)),
            );
        let trigger = if is_desktop() { trigger.max_w(px(220.0)) } else { trigger };
        if !is_desktop() {
            let items = move || {
                let entries = screen_hosts(desk)
                    .into_iter()
                    .map(|host| MenuButtonItem::new(host.key(), host_action_name(host)).checked(host == active));
                vec![MenuButtonItem::section(tr("app.screens_looking.screen"), entries).single_selection(true)]
            };
            let pick_by_key = move |key: &str| {
                if let Some(target) = untracked(|| screen_hosts(desk)).into_iter().find(|h| h.key().as_ref() == key) {
                    look_at(desk, target);
                }
            };
            let spoken = move || tr_args("app.screens_looking.screen_computer_name", &[("name", &active_name())]);
            return system_menu(spoken, items, pick_by_key, trigger).min_w(px(0.0)).flex_shrink(1.0).into_element();
        }
        animate_popover(
            popover()
                .open(move || Some(listed.get()))
                .on_open_change(move |event: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(open, _) = event {
                        listed.set(*open);
                    }
                })
                .placement(Placement::Bottom)
                .align(Align::Start)
                .offset(px(6.0))
                .margin(px(8.0))
                .trigger(trigger)
                .child(dynamic(host_list(desk, Some(active), listed, NavZone::Session))),
            Placement::Bottom,
            Align::Start,
        )
        .into_element()
    });
    view().flex_row().items_center().min_w(px(0.0)).flex_shrink(1.0).child(single).child(switcher)
}

/// Centered loading or refusal overlay shown inside the muted screen canvas until a frame arrives.
fn screen_status(host: Host, looking: impl Fn() -> Looking + Copy + 'static) -> impl IntoElement {
    let refused = move || looking().refused().is_some();
    let loading = move || looking().refused().is_none() && looking().size().is_none();
    let words = move || -> SharedString {
        if let Some(why) = looking().refused() {
            return why;
        }
        tr_args("app.screens_looking.asking_for_a_picture_of_name", &[("name", &host.computer_name())])
    };
    when(
        move || refused() || loading(),
        move || {
            view()
                .absolute()
                .inset(px(0.0))
                .items_center()
                .justify_center()
                .gap_2()
                .p_4()
                .bg(crate::ui::paint::MUTED)
                .test_id("screen-status")
                .child(
                    label(words, Type::Meta)
                        .max_w(px(360.0))
                        .text_center()
                        .text_pretty()
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .child(when(refused, move || {
                    button(Variant::Default, Size::Sm, Tr("common.try_again"))
                        .test_id("screen-try-again")
                        .on_press(move || host.look_at_screen())
                        .nav_focus_in_trap(1, 10, true, move || {
                            host.look_at_screen();
                            true
                        })
                }))
        },
    )
}

pub(crate) fn screen(desk: Desk) -> impl IntoElement {
    let active = computed(move || active_host(desk));
    dynamic(move || {
        let Some(host) = active.get() else {
            return view().into_element();
        };
        untracked(|| viewer(desk, host).into_element())
    })
}

fn viewer(desk: Desk, host: Host) -> impl IntoElement {
    let looking = move || host.looking().unwrap_or_default();
    let face = face_id(host);
    let remote_controls = RemoteControls::new();
    // Desktop keeps the compact text, key, and clipboard strip open by default; mobile uses the
    // floating thumb-zone HUD and live keyboard bar instead for maximum canvas height.
    let (controls_open, full) = (signal(is_desktop()), signal(false));
    let input_focused = signal(false);
    let password_field = element_ref();
    let live_field = element_ref();
    let sees = move || looking().refused().is_none();
    let takes_keys =
        move || looking().size().is_some() && !looking().locked() && !input_focused.get() && !face.typing_password();

    // Suspend Icebow's global keyboard shortcuts while the remote screen canvas captures hardware
    // keys so chords like Cmd/Ctrl+K, N, T, F, P, and Escape go straight to the remote computer.
    if let Some(kb) = crate::keybindings::current_keybindings() {
        let capturing = computed(move || sees() && takes_keys());
        effect(move || kb.set_remote_screen_capturing(capturing.get()));
        cleanup(move || kb.set_remote_screen_capturing(false));
    }

    // Remember the last sized `Looking` snapshot so unmount cleanup can still release drag lock
    // even if `host.looking()` was already cleared before `cleanup` runs.
    let last_sized_looking = stored(untracked(|| {
        let cur = looking();
        cur.size().is_some().then_some(cur)
    }));
    effect(move || {
        let cur = looking();
        if cur.size().is_some() {
            last_sized_looking.replace(Some(cur));
        }
    });

    // Release any active drag lock if the viewer unmounts cleanly.
    cleanup(move || {
        let current = untracked(looking);
        if current.size().is_some() {
            remote_controls.release_drag_lock(host, &current);
        } else if let Some(prev) = last_sized_looking.with(|slot| slot.clone()) {
            remote_controls.release_drag_lock(host, &prev);
        }
    });

    let was_locked = stored(false);
    effect(move || {
        let locked = looking().locked();
        let prev = was_locked.replace(locked);
        if prev && !locked {
            face.unlocked();
        } else if !prev && locked {
            remote_controls.reset_zoom(host);
            remote_controls.dismiss_overlays();
        }
    });
    face.unlock_at_first_sight();
    effect(move || {
        let current = looking();
        untracked(|| remote_controls.follow_dialog(host, &current));
    });

    focus_scope(
        NavZone::Session,
        move || !full.get(),
        true,
        Some(Rc::new(move || {
            host.stop_looking();
            true
        })),
        move || {
            let middle = host_control(desk, host);
            let tools = view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .child(when(
                    move || looking().asked() && !looking().locked() && sees(),
                    move || {
                        let words = move || {
                            if looking().whole() {
                                tr("app.screens_looking.the_question")
                            } else {
                                tr("app.screens_looking.whole_screen")
                            }
                        };
                        button(Variant::Default, Size::Sm, words)
                            .on_press(move || {
                                remote_controls.reset_zoom(host);
                                host.see_whole_screen(!looking().whole());
                            })
                            .nav_focus_in_trap(0, 10, false, move || {
                                remote_controls.reset_zoom(host);
                                host.see_whole_screen(!looking().whole());
                                true
                            })
                    },
                ))
                .child(when(
                    move || is_desktop() && sees() && !looking().locked(),
                    move || shortcuts_control(host, looking, remote_controls, || {}),
                ))
                .child(when(move || is_desktop() && sees() && !looking().locked(), move || clipboard_control(host)))
                .child(when(
                    move || is_desktop() && sees() && !looking().locked(),
                    move || {
                        small_icon_button(Icon::Keyboard, || tr("app.screens_looking.text_keys"))
                            .test_id("screen-toggle-controls")
                            .selected(move || controls_open.get())
                            .style_when(
                                move || controls_open.get(),
                                |s| s.bg(|| nsh_base::theme().muted).text_color(|| nsh_base::theme().foreground),
                            )
                            .on_press(move || controls_open.update(|open| *open = !*open))
                            .nav_focus_in_trap(0, 40, false, move || {
                                controls_open.update(|open| *open = !*open);
                                true
                            })
                    },
                ))
                .child(when(
                    move || sees() && !looking().locked(),
                    move || controls_guide_button(looking, remote_controls),
                ))
                .child(when(sees, move || {
                    small_icon_button(Icon::Expand, || tr("app.screens_looking.full_screen"))
                        .test_id("screen-full")
                        .on_press(move || full.set(true))
                        .nav_focus_in_trap(0, 60, false, move || {
                            full.set(true);
                            true
                        })
                }));
            let picture = when(sees, move || {
                screen_picture(
                    move || looking().source(),
                    move || looking().frame_geometry(),
                    remote_controls.zoom(),
                    move || remote_controls.mode(),
                    remote_controls.cursor(),
                    remote_controls.drag_locked(),
                    move || remote_controls.taps_from_ms(),
                    move |action| {
                        if matches!(action, ScreenAction::Focus | ScreenAction::Click { .. }) {
                            input_focused.set(false);
                        }
                        handle_screen_action(host, looking, remote_controls, action, password_field);
                    },
                    move || !full.get() && takes_keys(),
                )
            });
            let body_ref = element_ref();
            let body_metrics = signal((0.0_f32, 0.0_f32));
            watch_measure(
                move || body_ref.node(),
                move |m: &Measurement, _root: nsh_core::Size<Points>| {
                    let next = (m.page.y.0, m.frame.size.height.0);
                    let prev = body_metrics.get_untracked();
                    if (prev.0 - next.0).abs() > 0.5 || (prev.1 - next.1).abs() > 0.5 {
                        body_metrics.set(next);
                    }
                },
            );
            let tabletop_split = move || match fold_posture() {
                FoldPosture::Tabletop { hinge_top, hinge_bottom, .. } if keyboard_height().0 == 0.0 => {
                    let (top_y, body_h) = body_metrics.get();
                    let hinge = (hinge_bottom - hinge_top).max(0.0);
                    let mut top_h = (hinge_top - top_y - 8.0).max(160.0);
                    if body_h > 0.0 {
                        let max_top = (body_h - hinge - 160.0).max(160.0);
                        top_h = top_h.min(max_top);
                    }
                    Some((top_h, hinge))
                }
                _ => None,
            };
            let stage = view()
                .flex_1()
                .min_h(px(0.0))
                .style_with(move |s| match tabletop_split() {
                    Some((top_h, _)) => s.flex_none().basis(px(top_h)),
                    None => s,
                })
                .relative()
                .bg(crate::ui::paint::MUTED)
                .test_id("looking-stage")
                .child(picture)
                .child(zoom_reset_pill(host, remote_controls))
                .child(clipboard_status_pill(host))
                .child(mobile_thumb_hud(host, looking, remote_controls, input_focused, live_field, None))
                .child(mobile_guide_overlay(looking, remote_controls))
                .child(screen_status(host, looking));
            let tabletop_hinge = view()
                .flex_shrink_0()
                .style_with(move |s| s.h(px(tabletop_split().map_or(0.0, |(_, h)| h))))
                .pointer_events(PointerEvents::None)
                .accessibility_elements_hidden(true)
                .test_id("looking-tabletop-hinge");
            let tabletop_trackpad = when(
                move || {
                    tabletop_split().is_some()
                        && !full.get()
                        && !is_desktop()
                        && sees()
                        && looking().size().is_some()
                        && !looking().locked()
                        && !remote_controls.is_mobile_typing()
                        && !input_focused.get()
                },
                move || tabletop_trackpad_surface(host, looking, remote_controls, input_focused, password_field),
            );
            let tabletop_hud = when(
                move || tabletop_split().is_some() && !full.get(),
                move || mobile_thumb_hud_docked(host, looking, remote_controls, input_focused, live_field, None),
            );
            let offers_to_keep = computed(move || {
                unlock::keeps()
                    && !face.kept.get()
                    && host.password_ask().is_none()
                    && sees()
                    && looking().size().is_some()
                    && !looking().locked()
                    && !controls_open.get()
                    && !full.get()
            });
            // A line that is out of sight takes no password, so keys go to the computer again.
            effect(move || {
                if !offers_to_keep.get() {
                    face.setup.set(false);
                }
            });
            let save_bar = when(
                move || offers_to_keep.get(),
                move || {
                    let setup = when(
                        move || face.setup.get(),
                        move || {
                            let field = secret_field(
                                unlock::biometry_kind().password_for_key(),
                                tr_string("app.screens_looking.computer_password"),
                                || "common.save",
                                || true,
                                true,
                                None,
                                move |password| face.save(password),
                                None::<fn()>,
                            );
                            view().flex_row().items_center().justify_center().gap_2().w_full().child(field).child(
                                button(Variant::Default, Size::Sm, Tr("common.cancel"))
                                    .on_press(move || face.setup.set(false))
                                    .nav_focus_in_trap(2, 40, false, move || {
                                        face.setup.set(false);
                                        true
                                    }),
                            )
                        },
                    );
                    let offer = when(
                        move || !face.setup.get(),
                        move || {
                            button(Variant::Default, Size::Sm, Tr(unlock::biometry_kind().save_password_key()))
                                .on_press(move || face.setup.set(true))
                                .nav_focus_in_trap(2, 40, false, move || {
                                    face.setup.set(true);
                                    true
                                })
                        },
                    );
                    view().items_center().gap_2().child(setup).child(offer)
                },
            );
            let lower_controls = view()
                .gap_2()
                .style_when(move || tabletop_split().is_some(), |s| s.flex_1().min_h(px(0.0)))
                .test_id("looking-lower-deck")
                .child(tabletop_trackpad)
                .child(tabletop_hud)
                .child(save_bar)
                .child(when(move || !full.get(), move || dialog_answer(host, face, looking)))
                .child(when(
                    move || !full.get(),
                    move || mobile_keyboard_bar(host, looking, remote_controls, input_focused, live_field),
                ))
                .child(when(
                    move || !full.get(),
                    move || {
                        typed_in(host, face, looking, remote_controls, controls_open, input_focused, password_field)
                    },
                ));
            let body = view()
                .element_ref(&body_ref)
                .flex_1()
                .gap_2()
                .px_2p5()
                .py_2()
                .style_when(move || tabletop_split().is_some(), |s| s.gap_0())
                .child(stage)
                .child(tabletop_hinge)
                .child(lower_controls)
                .child(when(
                    move || full.get(),
                    move || {
                        full_screen(
                            host,
                            face,
                            looking,
                            takes_keys,
                            remote_controls,
                            input_focused,
                            full,
                            password_field,
                            live_field,
                        )
                    },
                ));
            result_frame_with(
                Icon::Screen,
                tr("app.screens_looking.screen"),
                "",
                Some(middle),
                move || host.stop_looking(),
                tools,
                Vec::new(),
                body,
            )
        },
    )
}

/// The dialog on the computer's screen that takes its password from here.
fn dialog_to_answer(host: Host, looking: Looking) -> Option<PasswordAsk> {
    host.password_ask().filter(|_| !looking.locked() && looking.refused().is_none())
}

/// Gives the computer's password to the dialog that waits for it, under the picture of its screen.
fn dialog_answer(host: Host, face: FaceId, looking: impl Fn() -> Looking + Copy + 'static) -> impl IntoElement {
    let ask = computed(move || dialog_to_answer(host, looking()));
    dynamic(move || {
        let ask = ask.get()?;
        Some(untracked(|| {
            let answer = password_answer(face.answers(&ask, Rc::new(|| {})), Size::Md);
            view().items_center().max_w(relative(1.0)).child(answer)
        }))
    })
}

/// A card that keeps what stands on it readable over the picture in full screen, and around it.
fn floating_card() -> View {
    view()
        .rounded(crate::ui::paint::CORNER_LG)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .shadow_lg()
}

/// What is typed on the computer, under the picture of its screen: its password while it is
/// locked, with Face ID where this device keeps it, else a quiet text, quick-key, and clipboard
/// sharing dock (on desktop; mobile uses the live keyboard bar when unlocked).
fn typed_in(
    host: Host,
    face: FaceId,
    looking: impl Fn() -> Looking + Copy + 'static,
    remote_controls: RemoteControls,
    controls_open: Signal<bool>,
    input_focused: Signal<bool>,
    password_field: ElementRef,
) -> impl IntoElement {
    let locked = computed(move || looking().locked());
    let shown = move || {
        let asks = locked.get() && face.looked.get();
        looking().refused().is_none() && (asks || (is_desktop() && controls_open.get()))
    };
    when(shown, move || {
        let name = move || host.host_name().unwrap_or_else(|| tr("app.screens_looking.the_computer"));
        let lock_heading =
            move || -> SharedString { tr_args("app.screens_looking.name_is_locked", &[("name", &name())]) };
        let is_locked = move || locked.get();
        let invites = move || {
            if locked.get() {
                tr_string("app.screens_looking.its_password")
            } else if !remote_controls.modifiers().is_empty() {
                tr_string("app.looking_controls.type_a_key_for_shortcut")
            } else {
                tr_args_string("app.screens_looking.type_on_name", &[("name", &name())])
            }
        };
        let acts = move || if locked.get() { "app.screens_looking.unlock" } else { "app.screens_looking.type_it" };
        let field = secret_field_with_focus(
            "app.screens_looking.type_on_the_computer",
            invites,
            acts,
            is_locked,
            locked.get_untracked() && !face.kept.get_untracked(),
            Some(&password_field),
            move |text| {
                let locked_now = locked.get_untracked();
                face.typed(&text, locked_now);
                if locked_now {
                    host.send_screen_input([Call::Type { text }, plain_press(Key::Return)]);
                } else {
                    let modifiers = remote_controls.take_modifiers();
                    if !modifiers.is_empty() && host.screen_control() && text.chars().count() == 1 {
                        host.send_screen_input([Call::Hotkey { key: text, modifiers }]);
                    } else {
                        host.send_screen_input([Call::Type { text }]);
                    }
                }
            },
            Some(move || {
                if !locked.get_untracked() {
                    let modifiers = remote_controls.take_modifiers();
                    host.send_screen_input([Call::Press { key: Key::Return, modifiers }]);
                }
            }),
            Some(move |focused| input_focused.set(focused)),
        );

        let paste_btn = when(
            move || !locked.get(),
            move || {
                icon_button(Icon::ClipboardPaste, l("app.looking.paste_to_remote"))
                    .test_id("screen-quick-paste")
                    .on_press(move || host.paste_local_clipboard_to_screen(true))
                    .nav_focus_in_trap(2, 30, false, move || {
                        host.paste_local_clipboard_to_screen(true);
                        true
                    })
            },
        );
        let copy_btn = when(
            move || !locked.get(),
            move || {
                icon_button(Icon::Copy, l("app.looking.copy_from_remote"))
                    .test_id("screen-quick-copy")
                    .on_press(move || host.pull_remote_clipboard(true))
                    .nav_focus_in_trap(2, 31, false, move || {
                        host.pull_remote_clipboard(true);
                        true
                    })
            },
        );
        let controls = view()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_1p5()
            .w_full()
            .child(field)
            .child(paste_btn)
            .child(copy_btn);
        let lock_header = when(is_locked, move || {
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .max_w(relative(1.0))
                .px_3()
                .text_color(|| nsh_base::theme().muted_foreground)
                .child(view().flex_shrink_0().child(icon_of(|| Icon::Lock, 14.0)))
                .child(label(lock_heading, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        });
        let unlocked_keys =
            when(move || !locked.get(), move || quick_keys_strip(host, looking, remote_controls, false));
        let gesture_hint = when(
            move || !locked.get(),
            move || {
                let text = move || -> SharedString {
                    if remote_controls.is_right_click_armed() {
                        tr("app.screens_looking.next_click_will_right_click")
                    } else {
                        tr("app.screens_looking.click_drag_right_click_scroll_pinch_to_z")
                    }
                };
                label(text, Type::Micro).text_center().text_color(crate::ui::paint::MUTED_FG)
            },
        );
        let face_id = when(
            move || face.kept.get() && locked.get(),
            move || {
                let words = move || {
                    tr(if face.is_busy() { "app.face_id.checking" } else { unlock::biometry_kind().unlock_with_key() })
                };
                button(Variant::Primary, Size::Sm, words)
                    .disabled(move || face.is_busy())
                    .on_press(move || face.unlock())
                    .nav_focus_in_trap(4, 10, true, move || {
                        face.unlock();
                        true
                    })
            },
        );
        let remember_face = when(
            move || unlock::keeps() && !face.kept.get() && locked.get(),
            move || {
                check_option(
                    tr(unlock::biometry_kind().save_password_key()),
                    move || face.remember.get(),
                    move |checked| face.remember.set(checked),
                )
            },
        );
        view()
            .items_center()
            .gap_1p5()
            .pb_1()
            .child(lock_header)
            .child(controls)
            .child(unlocked_keys)
            .child(gesture_hint)
            .child(face_id)
            .child(remember_face)
    })
}

/// Touch trackpad surface placed in the lower half of a [`FoldPosture::Tabletop`] remote-screen
/// view so one-finger glide, taps, two-finger right-click, and scrolling drive the virtual cursor
/// on the display above the fold.
fn tabletop_trackpad_surface(
    host: Host,
    looking: impl Fn() -> Looking + Copy + 'static,
    remote_controls: RemoteControls,
    input_focused: Signal<bool>,
    password_field: ElementRef,
) -> impl IntoElement {
    let pad = screen_picture_with_scroll(
        || tr("app.looking_controls.trackpad"),
        move || looking().frame_geometry(),
        remote_controls.zoom(),
        || ScreenInputMode::Trackpad,
        remote_controls.cursor(),
        remote_controls.drag_locked(),
        move || remote_controls.is_natural_scroll(),
        move || remote_controls.taps_from_ms(),
        move |action| {
            if matches!(action, ScreenAction::Resize(_)) {
                return;
            }
            if matches!(action, ScreenAction::Focus | ScreenAction::Click { .. }) {
                input_focused.set(false);
            }
            handle_screen_action(host, looking, remote_controls, action, password_field);
        },
        || false,
    )
    .bg(|| nsh_base::theme().card.opacity(0.0));
    view()
        .flex_1()
        .min_h(px(88.0))
        .relative()
        .rounded(crate::ui::paint::CORNER_LG)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .overflow_hidden()
        .test_id("looking-tabletop-trackpad")
        .child(pad)
        .child(
            view()
                .absolute()
                .inset_0()
                .px_3()
                .items_center()
                .justify_center()
                .pointer_events(PointerEvents::None)
                .child(
                    label(move || remote_controls.hint(), Type::Micro)
                        .text_center()
                        .text_pretty()
                        .text_color(crate::ui::paint::MUTED_FG),
                ),
        )
}

/// The picture of the computer's screen filling the window, over everything; on a computer the
/// window takes the whole screen too, and gives it back as it was once this ends, as it does when
/// the window leaves full screen by other means.
#[allow(clippy::too_many_arguments)]
fn full_screen(
    host: Host,
    face: FaceId,
    looking: impl Fn() -> Looking + Copy + 'static,
    takes_keys: impl Fn() -> bool + Copy + 'static,
    remote_controls: RemoteControls,
    input_focused: Signal<bool>,
    full: Signal<bool>,
    password_field: ElementRef,
    live_field: ElementRef,
) -> impl IntoElement {
    let window = current_window();
    let was = window.state().map(|state| state.mode);
    let takes_window = is_desktop() && was != Some(WindowMode::FullScreen);
    let back = was.unwrap_or(WindowMode::Normal);
    if takes_window {
        let entered = std::cell::Cell::new(false);
        window.set_mode(WindowMode::FullScreen);
        window.on_mode_change(move |mode, _| {
            if mode == WindowMode::FullScreen {
                entered.set(true);
            } else if entered.get() {
                let _ = full.try_set(false);
            }
        });
    }
    let window = stored(window);
    if takes_window {
        cleanup(move || {
            let _ = window.try_with(|window| {
                if window.state().is_some_and(|state| state.mode == WindowMode::FullScreen) {
                    window.set_mode(back);
                }
            });
        });
    }
    let leave = move || {
        if takes_window {
            window.with(|window| window.set_mode(back));
        }
        full.set(false);
    };
    // Start full screen with the desktop dock tucked away unless locked so the remote screen fills edge to edge.
    let full_controls = signal(false);
    focus_scope(
        NavZone::Session,
        || true,
        true,
        Some(Rc::new(move || {
            leave();
            true
        })),
        move || {
            let picture = crate::ui::screen_picture_with_scroll(
                move || looking().source(),
                move || looking().frame_geometry(),
                remote_controls.zoom(),
                move || remote_controls.mode(),
                remote_controls.cursor(),
                remote_controls.drag_locked(),
                move || remote_controls.is_natural_scroll(),
                move || remote_controls.taps_from_ms(),
                move |action| {
                    if matches!(action, ScreenAction::Focus | ScreenAction::Click { .. }) {
                        input_focused.set(false);
                    }
                    handle_screen_action(host, looking, remote_controls, action, password_field);
                },
                takes_keys,
            )
            .bg(|| nsh_base::theme().background.opacity(0.0));
            let is_tabletop_deck =
                move || matches!(fold_posture(), FoldPosture::Tabletop { .. }) && keyboard_height().0 == 0.0;
            // Keep a single persistent instance of `dialog_answer`, `typed_in`, and
            // `mobile_keyboard_bar` stacked inside one bottom flex column with one keyboard inset
            // so they never cover the picture, overlap each other, drop behind the keyboard, or
            // swap `ElementRef`s on Tabletop / keyboard transitions.
            let answering = computed(move || dialog_to_answer(host, looking()).is_some());
            let show_typed_in = computed(move || looking().locked() || (is_desktop() && full_controls.get()));
            let show_typing_bar = computed(move || {
                !is_desktop() && !looking().locked() && (remote_controls.is_mobile_typing() || input_focused.get())
            });
            let any_bottom = move || answering.get() || show_typed_in.get() || show_typing_bar.get();
            let bottom_bar = view()
                .flex_shrink_0()
                .items_center()
                .px_3()
                .gap_2()
                .style_with(move |s| {
                    if !any_bottom() {
                        s.hidden()
                    } else {
                        s.pt_2().pb(if is_tabletop_deck() { px(12.0) } else { px(16.0 + keyboard_height().0) })
                    }
                })
                .test_id("full-screen-bottom-bar")
                .child(when(
                    move || answering.get(),
                    move || {
                        floating_card()
                            .max_w(relative(1.0))
                            .px_3()
                            .py_2()
                            .test_id("full-screen-answer")
                            .child(dialog_answer(host, face, looking))
                    },
                ))
                .child(when(
                    move || show_typed_in.get(),
                    move || {
                        floating_card()
                            .max_w(px(560.0))
                            .w_full()
                            .px_3()
                            .pt_2p5()
                            .pb_1p5()
                            .test_id("full-screen-typed-in")
                            .child(typed_in(
                                host,
                                face,
                                looking,
                                remote_controls,
                                full_controls,
                                input_focused,
                                password_field,
                            ))
                    },
                ))
                .child(when(
                    move || show_typing_bar.get(),
                    move || {
                        floating_card()
                            .w_full()
                            .px_2p5()
                            .py_1p5()
                            .test_id("full-screen-typing-bar")
                            .child(mobile_keyboard_bar(host, looking, remote_controls, input_focused, live_field))
                    },
                ));
            let stage = view()
                .flex_1()
                .min_h(px(0.0))
                .relative()
                .test_id("full-screen-picture")
                .child(picture)
                .child(zoom_reset_pill(host, remote_controls))
                .child(clipboard_status_pill(host))
                .child(mobile_thumb_hud(
                    host,
                    looking,
                    remote_controls,
                    input_focused,
                    live_field,
                    Some(std::rc::Rc::new(leave)),
                ))
                .child(mobile_guide_overlay(looking, remote_controls));
            let deck = view()
                .flex_1()
                .min_h(px(0.0))
                .gap_2()
                .px_3()
                .py_2p5()
                .bg(crate::ui::paint::BACKGROUND)
                .test_id("full-screen-tabletop-deck")
                .child(when(
                    move || {
                        is_tabletop_deck()
                            && !is_desktop()
                            && looking().refused().is_none()
                            && looking().size().is_some()
                            && !looking().locked()
                            && !remote_controls.is_mobile_typing()
                            && !input_focused.get()
                    },
                    move || tabletop_trackpad_surface(host, looking, remote_controls, input_focused, password_field),
                ))
                .child(mobile_thumb_hud_docked(
                    host,
                    looking,
                    remote_controls,
                    input_focused,
                    live_field,
                    Some(std::rc::Rc::new(leave)),
                ));
            let body = view().flex_1().relative().child(stage).child(bottom_bar);
            let show_corner_shrink = move || {
                is_desktop() || looking().locked() || looking().refused().is_some() || looking().size().is_none()
            };
            let pin_desktop_corner = move || !is_desktop() || full_controls.get() || looking().locked();
            let corner_tools = view()
                .flex_row()
                .gap_2()
                .opacity(move || if pin_desktop_corner() { 1.0_f32 } else { 0.0 })
                .transition_opacity()
                .duration(crate::ui::INSTANT)
                .ease_out()
                .hover(|s| s.opacity(1.0))
                .focus_within(|s| s.opacity(1.0))
                .child(when(
                    move || is_desktop() && !looking().locked(),
                    move || {
                        icon_button(Icon::ClipboardPaste, l("app.looking.paste_clipboard"))
                            .bg(|| nsh_base::theme().card)
                            .shadow_lg()
                            .on_press(move || host.paste_local_clipboard_to_screen(true))
                            .nav_focus_in_trap(0, 10, false, move || {
                                host.paste_local_clipboard_to_screen(true);
                                true
                            })
                    },
                ))
                .child(when(
                    move || is_desktop() && !looking().locked(),
                    move || {
                        icon_button(Icon::Copy, l("app.looking.copy_remote"))
                            .bg(|| nsh_base::theme().card)
                            .shadow_lg()
                            .on_press(move || host.pull_remote_clipboard(true))
                            .nav_focus_in_trap(0, 20, false, move || {
                                host.pull_remote_clipboard(true);
                                true
                            })
                    },
                ))
                .child(when(
                    move || is_desktop() && !looking().locked(),
                    move || {
                        icon_button(Icon::Keyboard, l("app.looking.text_and_keys"))
                            .bg(|| nsh_base::theme().card)
                            .shadow_lg()
                            .on_press(move || full_controls.update(|open| *open = !*open))
                            .nav_focus_in_trap(0, 30, false, move || {
                                full_controls.update(|open| *open = !*open);
                                true
                            })
                    },
                ))
                .child(when(show_corner_shrink, move || {
                    icon_button(Icon::Shrink, l("app.looking.leave_full_screen"))
                        .bg(|| nsh_base::theme().card)
                        .shadow_lg()
                        .on_press(leave)
                        .nav_focus_in_trap(0, 40, true, move || {
                            leave();
                            true
                        })
                }));
            filling_with_deck("app.screens_looking.the_computers_screen", corner_tools, body, deck, leave)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_controls_guide_opens_and_dismisses_cleanly() {
        use nsh_core::platform::{Idiom, Os};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn GuideBench() -> impl IntoElement {
            let controls = RemoteControls::new();
            let looking = Looking::default;
            crate::app_window().id("guide").open(true).content(move || {
                view()
                    .w(px(390.0))
                    .h(px(760.0))
                    .relative()
                    .child(controls_guide_button(looking, controls))
                    .child(mobile_guide_overlay(looking, controls))
            })
        }

        let mut config = EngineConfig::new(Root::of::<GuideBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        config.viewport = nsh_core::Size::new(Points(390.0), Points(760.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:screen-controls-guide").unwrap();
        app.press("id:screen-controls-guide").unwrap();
        app.wait_for("text:Trackpad mode (default)").unwrap();
        app.wait_for("text:2-finger tap").unwrap();
        app.press("id:screen-guide-dismiss").unwrap();
        app.wait_until("guide dismissed", std::time::Duration::from_secs(2), |screen| {
            screen.layout("id:screen-mobile-guide-overlay").ok().flatten().is_none()
        })
        .unwrap();
    }

    #[test]
    fn a_dialog_seen_on_the_screen_is_answered_clear_of_the_picture_and_no_key_goes_with_the_password()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        use icebow_client::Update;
        use icebow_proto::{Area, Bytes, Display, Picture};
        use nsh_core::platform::{Idiom, Os};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::prefs::keybindings::{ActionId, Keybindings, KeybindingsConfig};

        /// Shortcuts that reached Icebow, which it leaves to the computer while its keys go there.
        static KEPT_HERE: AtomicUsize = AtomicUsize::new(0);
        static ASKED: AtomicBool = AtomicBool::new(false);

        #[component]
        fn ViewerBench() -> impl IntoElement {
            let root = std::env::temp_dir().join(format!("icebow-viewer-dialog-{}", std::process::id()));
            let homes = ["here", "studio"].map(|name| root.join(name));
            for home in &homes {
                let _ = std::fs::create_dir_all(home);
            }
            let kb = Keybindings::in_memory(KeybindingsConfig::default());
            provide_context(kb);
            kb.register_action(ActionId::TerminalNewTab, || {
                KEPT_HERE.fetch_add(1, Ordering::SeqCst);
                true
            });
            let desk = Desk::test_with_homes(&homes);
            let host = untracked(|| desk.hosts())[1];
            host.look_at_screen();
            host.hear_for_test(Update::Picture(Box::new(Picture {
                displays: vec![Display { width: 1512.0, height: 982.0, main: true }],
                view: Area { x: 0.0, y: 0.0, width: 1512.0, height: 982.0 },
                jpeg: Bytes(vec![0xff, 0xd8]),
                width: 1512,
                height: 982,
                ..Picture::default()
            })));
            cleanup(move || {
                for host in untracked(|| desk.hosts()) {
                    host.end();
                }
                let _ = std::fs::remove_dir_all(&root);
            });
            // The viewer covers the window, so the computer is heard from beside it.
            spawn(async move {
                let mut asked = false;
                loop {
                    timer(std::time::Duration::from_millis(10)).await;
                    if ASKED.load(Ordering::SeqCst) != asked {
                        asked = !asked;
                        let password = asked.then(|| PasswordAsk { window: 7, says: "sudo asks".into() });
                        host.hear_for_test(Update::Asking { asking: asked, at_computer: false, password });
                    }
                }
            });
            crate::app_window()
                .id("viewer")
                .open(true)
                .content(move || view().flex_1().child(kb.keyboard_host()).child(screen(desk)))
        }

        let mut config = EngineConfig::new(Root::of::<ViewerBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Pad;
        config.viewport = nsh_core::Size::new(Points(1180.0), Points(820.0));
        let mut app = Headless::start(config)?;
        let kept_here = |app: &mut Headless| -> Result<usize, String> {
            let before = KEPT_HERE.load(Ordering::SeqCst);
            app.press_key("cmd+t")?;
            Ok(KEPT_HERE.load(Ordering::SeqCst) - before)
        };
        app.wait_for("id:screen-full")?;
        assert_eq!(kept_here(&mut app)?, 0, "keys go to the computer whose screen is shown");

        ASKED.store(true, Ordering::SeqCst);
        app.wait_for("id:password-answer")?;
        app.press("id:password-answer")?;
        app.wait_for("id:password-line")?;
        assert_eq!(kept_here(&mut app)?, 1, "no key may go to the computer while its password is typed here");
        ASKED.store(false, Ordering::SeqCst);
        app.wait_until("the line goes with its dialog", std::time::Duration::from_secs(2), |screen| {
            screen.layout("id:password-line").ok().flatten().is_none()
        })?;
        assert_eq!(kept_here(&mut app)?, 0, "keys go to the computer again");

        ASKED.store(true, Ordering::SeqCst);
        app.press("id:screen-full")?;
        app.wait_for("id:full-screen-answer")?;
        let place = |app: &Headless, id: &str| -> Result<(f32, f32), String> {
            let found = app.screen().layout(&format!("id:{id}"))?.ok_or_else(|| format!("no {id}"))?.bounds;
            Ok((found.origin.y.0, found.origin.y.0 + found.size.height.0))
        };
        let ((_, picture), (top, bottom)) = (place(&app, "full-screen-picture")?, place(&app, "full-screen-answer")?);
        assert!(picture > 400.0 && picture <= top, "the answer covers the picture and its buttons: {picture} > {top}");
        assert!(bottom <= 820.0, "the answer leaves the screen: {bottom}");
        Ok(())
    }

    #[test]
    fn tabletop_pose_keeps_remote_screen_above_fold_and_controls_below_fold() -> Result<(), Box<dyn std::error::Error>>
    {
        use icebow_client::Update;
        use icebow_proto::{Area, Bytes, Display, Picture};
        use nsh_core::platform::{Idiom, Os, ReservedRegion, ReservedRegionKind, ReservedRegions, SizeClass};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn TabletopLookingBench() -> impl IntoElement {
            let root = std::env::temp_dir().join(format!("icebow-looking-tabletop-{}", std::process::id()));
            let homes = ["here", "studio"].map(|name| root.join(name));
            for home in &homes {
                let _ = std::fs::create_dir_all(home);
            }
            let desk = Desk::test_with_homes(&homes);
            let host = untracked(|| desk.hosts())[1];
            host.look_at_screen();
            host.hear_for_test(Update::Picture(Box::new(Picture {
                displays: vec![Display { width: 1512.0, height: 982.0, main: true }],
                view: Area { x: 0.0, y: 0.0, width: 1512.0, height: 982.0 },
                jpeg: Bytes(vec![0xff, 0xd8]),
                width: 1512,
                height: 982,
                ..Picture::default()
            })));
            cleanup(move || {
                for host in untracked(|| desk.hosts()) {
                    host.end();
                }
                let _ = std::fs::remove_dir_all(&root);
            });
            crate::app_window().id("tabletop-looking").open(true).content(move || view().flex_1().child(screen(desk)))
        }

        let mut config = EngineConfig::new(Root::of::<TabletopLookingBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        config.environment.horizontal_size_class = Some(SizeClass::Regular);
        config.environment.vertical_size_class = Some(SizeClass::Regular);
        config.viewport = nsh_core::Size::new(Points(669.0), Points(951.0));
        config.environment.reserved_regions = ReservedRegions::new([ReservedRegion::new(
            ReservedRegionKind::Division,
            Bounds::new(Point::new(Points(0.0), Points(465.0)), nsh_core::Size::new(Points(669.0), Points(21.0))),
        )]);
        let mut app = Headless::start(config)?;

        // Fullscreen Tabletop via `filling_with_deck`: picture above hinge_top (465), trackpad & HUD below hinge_bottom (486).
        app.wait_for("id:screen-full")?;
        app.press("id:screen-full")?;
        app.wait_for("id:full-screen-picture")?;
        app.wait_for("id:looking-tabletop-trackpad")?;
        app.wait_for("id:screen-tabletop-hud")?;

        let pic = app.screen().layout("id:full-screen-picture")?.ok_or("no full-screen-picture")?.bounds;
        let deck = app.screen().layout("id:filling-deck")?.ok_or("no filling-deck")?.bounds;
        let pad = app.screen().layout("id:looking-tabletop-trackpad")?.ok_or("no looking-tabletop-trackpad")?.bounds;
        assert!(
            pic.origin.y.0 + pic.size.height.0 <= 466.0,
            "fullscreen picture must stay above hinge_top (465): {pic:?}"
        );
        assert!(deck.origin.y.0 >= 485.0, "tabletop deck must sit below hinge_bottom (486): {deck:?}");
        assert!(pad.origin.y.0 >= 485.0, "tabletop trackpad must sit below hinge_bottom (486): {pad:?}");
        Ok(())
    }

    #[test]
    fn full_screen_answer_and_typing_bar_stack_above_keyboard_without_overlap() -> Result<(), Box<dyn std::error::Error>>
    {
        use icebow_client::Update;
        use icebow_proto::{Area, Bytes, Display, Picture};
        use nsh_core::platform::{Idiom, Os};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn FullScreenAnswerTypingBench() -> impl IntoElement {
            let root = std::env::temp_dir().join(format!("icebow-looking-answer-kb-{}", std::process::id()));
            let homes = ["here", "studio"].map(|name| root.join(name));
            for home in &homes {
                let _ = std::fs::create_dir_all(home);
            }
            let desk = Desk::test_with_homes(&homes);
            let host = untracked(|| desk.hosts())[1];
            host.look_at_screen();
            host.hear_for_test(Update::Picture(Box::new(Picture {
                displays: vec![Display { width: 1512.0, height: 982.0, main: true }],
                view: Area { x: 0.0, y: 0.0, width: 1512.0, height: 982.0 },
                jpeg: Bytes(vec![0xff, 0xd8]),
                width: 1512,
                height: 982,
                ..Picture::default()
            })));
            host.hear_for_test(Update::Asking {
                asking: true,
                at_computer: false,
                password: Some(PasswordAsk { window: 7, says: "System Settings asks".into() }),
            });
            cleanup(move || {
                for host in untracked(|| desk.hosts()) {
                    host.end();
                }
                let _ = std::fs::remove_dir_all(&root);
            });
            crate::app_window()
                .id("answer-typing-looking")
                .open(true)
                .content(move || view().flex_1().child(screen(desk)))
        }

        let mut config = EngineConfig::new(Root::of::<FullScreenAnswerTypingBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        config.viewport = nsh_core::Size::new(Points(466.0), Points(678.0));
        let mut app = Headless::start(config)?;

        app.wait_for("id:screen-full")?;
        app.press("id:screen-full")?;
        app.wait_for("id:full-screen-answer")?;
        // Open mobile keyboard bar while password dialog is also showing.
        app.wait_for("id:full-screen-picture >> id:screen-mobile-keyboard")?;
        app.press("id:full-screen-picture >> id:screen-mobile-keyboard")?;
        app.wait_for("id:full-screen-typing-bar")?;

        let ans = app.screen().layout("id:full-screen-answer")?.ok_or("no full-screen-answer")?.bounds;
        let kb_bar = app.screen().layout("id:full-screen-typing-bar")?.ok_or("no full-screen-typing-bar")?.bounds;
        assert!(
            ans.origin.y.0 + ans.size.height.0 <= kb_bar.origin.y.0 + 0.5,
            "answer card must stack above typing bar without overlapping: ans={ans:?}, kb_bar={kb_bar:?}"
        );

        // Raise software keyboard (280pt): both must stay strictly above y = 678 - 280 = 398pt.
        app.set_environment("keyboard-up", |env| {
            env.keyboard_height = Points(280.0);
        })?;
        app.settle();
        let ans_up = app.screen().layout("id:full-screen-answer")?.ok_or("no full-screen-answer up")?.bounds;
        let bar_up = app.screen().layout("id:full-screen-typing-bar")?.ok_or("no full-screen-typing-bar up")?.bounds;
        assert!(
            ans_up.origin.y.0 + ans_up.size.height.0 <= bar_up.origin.y.0 + 0.5,
            "with keyboard up, answer card must remain above typing bar: ans={ans_up:?}, bar={bar_up:?}"
        );
        assert!(
            bar_up.origin.y.0 + bar_up.size.height.0 <= 398.5,
            "typing bar must stay strictly above the 280pt keyboard (y <= 398): {bar_up:?}"
        );
        Ok(())
    }
}
