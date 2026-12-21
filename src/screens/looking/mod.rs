use std::rc::Rc;

use icebow_proto::{Call, Key};
use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::{Haptic, desktop::WindowMode, element::desktop::current_window, prelude::*};

use crate::{
    desk::Desk,
    host::{Host, off_thread},
    keybindings::{NavMode, NavZone, focus_scope},
    looking::Looking,
    ui::{
        Corner, Icon, Ink, NavFocusable, ScreenAction, Size, Type, Variant, animate_popover, button, check_option,
        corner, filling, icon_button, icon_of, ink, label, picker_button, result_frame_with, screen_picture,
        secret_field, secret_field_with_focus, small_icon_button, system_menu, waiting_icon_button,
    },
    unlock,
};

mod controls;

use controls::{
    ROW_HEIGHT, RemoteControls, clipboard_control, clipboard_status_pill, controls_guide_button, handle_screen_action,
    mobile_guide_overlay, mobile_keyboard_bar, mobile_thumb_hud, plain_press, quick_keys_strip, shortcuts_control,
    zoom_reset_pill,
};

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

/// Accessible name / tooltip for the toolbar Screen button across all reachable remote hosts.
pub(crate) fn button_name(desk: Desk) -> SharedString {
    let hosts = screen_hosts(desk);
    if hosts.iter().any(|host| host.asking()) {
        if hosts.len() > 1 { "Screen: a computer is asking".into() } else { "Screen: its system is asking".into() }
    } else {
        "Screen".into()
    }
}

/// Menu label for a single host in a system menu.
pub(crate) fn host_action_name(host: Host) -> SharedString {
    let name = host.computer_name();
    if host.asking() { format!("{name} (Asking)").into() } else { name }
}

/// Shared host list rendered inside the toolbar popover and the in-viewer host switcher.
fn host_list(desk: Desk, active: Option<Host>, listed: Signal<bool>) -> impl Fn() -> AnyElement + Clone + 'static {
    move || {
        let computers = move || screen_hosts(desk);
        let row = move |host: ReadSignal<Host>, idx: ReadSignal<usize>| {
            let host = host.get_untracked();
            let chosen = active.is_some_and(|current| current == host);
            let name = move || host.computer_name();
            let asking = move || host.asking();
            let is_current = move || active.is_none() && desk.current() == host;
            let spoken = move || {
                if asking() { SharedString::from(format!("{}, its system is asking", name())) } else { name() }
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
                .rounded(|| corner(Corner::Small))
                .hover(|s| s.bg(|| theme().muted))
                .test_id(&format!("look-at-screen-{}", host.key()))
                .accessibility_label(move || Some(spoken()))
                .on_press(pick_host)
                .nav_focus_scoped(NavZone::Session, row_num, 0, chosen || row_num == 0, move || {
                    pick_host();
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.nav().set_mode(NavMode::Session);
                    }
                    true
                })
                .child(view().text_color(|| theme().muted_foreground).child(icon_of(|| Icon::Screen, 13.0)))
                .child(label(name, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1))
                .child(when(asking, move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Attention)))
                        .child(label("Asking", Type::Micro).text_color(|| ink(Ink::Attention)))
                }))
                .child(when(
                    move || !asking() && is_current(),
                    || label("Current", Type::Micro).text_color(|| theme().muted_foreground),
                ))
                .child(when(
                    move || chosen,
                    || view().text_color(|| theme().foreground).child(icon_of(|| Icon::Check, 13.0)),
                ))
        };
        focus_scope(
            NavZone::Session,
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
                    .rounded(|| corner(Corner::Large))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().popover)
                    .text_color(|| theme().popover_foreground)
                    .shadow_lg()
                    .child(label("Screen", Type::Meta).px_2().py_1().text_color(|| theme().muted_foreground))
                    .child(each(computers, |host: &Host| host.key(), row))
            },
        )
    }
}

/// The desktop toolbar button that opens a remote computer's screen directly when only one is
/// connected, or opens a host picker popover when two or more are connected.
pub(crate) fn toolbar_button(desk: Desk) -> impl IntoElement {
    let any = computed(move || !screen_hosts(desk).is_empty());
    when(
        move || any.get(),
        move || {
            let listed = signal(false);
            let trigger = waiting_icon_button(Icon::Screen, move || button_name(desk), move || any_asking(desk))
                .test_id("look-at-screen")
                .selected(move || listed.get())
                .nav_focus_scoped(crate::keybindings::NavZone::Session, 0, 400, false, move || {
                    let hosts = untracked(|| screen_hosts(desk));
                    if hosts.len() == 1 {
                        listed.set(false);
                        look_at(desk, hosts[0]);
                    } else {
                        listed.update(|now| *now = !*now);
                    }
                    true
                });
            animate_popover(
                popover()
                    .open(move || Some(listed.get()))
                    .on_open_change(move |event: &PopoverEvent| {
                        if let PopoverEvent::OpenChange(open, _) = event {
                            if *open {
                                let hosts = untracked(|| screen_hosts(desk));
                                if hosts.len() == 1 {
                                    listed.set(false);
                                    look_at(desk, hosts[0]);
                                    return;
                                }
                            }
                            listed.set(*open);
                        }
                    })
                    .placement(Placement::Bottom)
                    .align(Align::End)
                    .offset(px(6.0))
                    .margin(px(8.0))
                    .trigger(trigger)
                    .child(dynamic(host_list(desk, None, listed))),
                Placement::Bottom,
                Align::End,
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
        .child(when(active_asking, || view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Attention))))
        .child(when(
            move || !active_asking(),
            || view().text_color(|| theme().muted_foreground).child(icon_of(|| Icon::Computer, 14.0)),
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
                        .text_color(|| theme().foreground),
                );
            if is_desktop() { badge.max_w(px(220.0)) } else { badge }
        },
    );
    let switcher = when(many, move || {
        let listed = signal(false);
        let trigger = picker_button(move || listed.get())
            .test_id("switch-screen-host")
            .accessibility_label(move || Some(SharedString::from(format!("Screen computer: {}", active_name()))))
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
                    .text_color(|| theme().muted_foreground)
                    .child(icon_of(|| Icon::ChevronDown, 13.0)),
            );
        let trigger = if is_desktop() { trigger.max_w(px(220.0)) } else { trigger };
        if !is_desktop() {
            let items = move || {
                let entries = screen_hosts(desk)
                    .into_iter()
                    .map(|host| MenuButtonItem::new(host.key(), host_action_name(host)).checked(host == active));
                vec![MenuButtonItem::section("Screen", entries).single_selection(true)]
            };
            let pick_by_key = move |key: &str| {
                if let Some(target) = untracked(|| screen_hosts(desk)).into_iter().find(|h| h.key().as_ref() == key) {
                    look_at(desk, target);
                }
            };
            let spoken = move || SharedString::from(format!("Screen computer: {}", active_name()));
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
                .child(dynamic(host_list(desk, Some(active), listed))),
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
        format!("Asking for a picture of {}\u{2026}", host.computer_name()).into()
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
                .bg(|| theme().muted)
                .test_id("screen-status")
                .child(
                    label(words, Type::Meta)
                        .max_w(px(360.0))
                        .text_center()
                        .text_pretty()
                        .text_color(|| theme().muted_foreground),
                )
                .child(when(refused, move || {
                    button(Variant::Default, Size::Sm, "Try again")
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

    // Suspend Icebow's global keyboard shortcuts while the remote screen canvas captures hardware
    // keys so chords like Cmd/Ctrl+K, N, T, F, P, and Escape go straight to the remote computer.
    if let Some(kb) = crate::keybindings::current_keybindings() {
        let capturing =
            computed(move || sees() && looking().size().is_some() && !looking().locked() && !input_focused.get());
        effect(move || kb.set_remote_screen_capturing(capturing.get()));
        cleanup(move || kb.set_remote_screen_capturing(false));
    }

    // Release any active drag lock if the viewer unmounts cleanly.
    cleanup(move || {
        let current = untracked(looking);
        remote_controls.release_drag_lock(host, &current);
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
                        let words =
                            move || SharedString::from(if looking().whole() { "The question" } else { "Whole screen" });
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
                    move || shortcuts_control(host, looking),
                ))
                .child(when(move || is_desktop() && sees() && !looking().locked(), move || clipboard_control(host)))
                .child(when(
                    move || is_desktop() && sees() && !looking().locked(),
                    move || {
                        small_icon_button(Icon::Keyboard, || "Text & keys".into())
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
                    small_icon_button(Icon::Expand, || "Full screen".into())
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
                    move |action| {
                        if matches!(action, ScreenAction::Focus | ScreenAction::Click { .. }) {
                            input_focused.set(false);
                        }
                        handle_screen_action(host, looking, remote_controls, action, password_field);
                    },
                    move || !full.get() && looking().size().is_some() && !looking().locked() && !input_focused.get(),
                )
            });
            let stage = view()
                .flex_1()
                .min_h(px(0.0))
                .relative()
                .bg(|| theme().muted)
                .child(picture)
                .child(zoom_reset_pill(host, remote_controls))
                .child(clipboard_status_pill(host))
                .child(mobile_thumb_hud(host, looking, remote_controls, input_focused, live_field))
                .child(mobile_guide_overlay(looking, remote_controls))
                .child(screen_status(host, looking));
            let face_bar = when(
                move || {
                    unlock::keeps()
                        && sees()
                        && looking().size().is_some()
                        && !looking().locked()
                        && !controls_open.get()
                        && !full.get()
                },
                move || {
                    let setup = when(
                        move || face.setup.get(),
                        move || {
                            let field = secret_field(
                                "Password for Face ID",
                                "Computer password",
                                || "Save",
                                || true,
                                true,
                                None,
                                move |password| face.save(password),
                                None::<fn()>,
                            );
                            view().flex_row().items_center().justify_center().gap_2().w_full().child(field).child(
                                button(Variant::Default, Size::Sm, "Cancel")
                                    .on_press(move || face.setup.set(false))
                                    .nav_focus_in_trap(2, 40, false, move || {
                                        face.setup.set(false);
                                        true
                                    }),
                            )
                        },
                    );
                    let action = when(
                        move || !face.setup.get(),
                        move || {
                            view()
                                .flex_row()
                                .justify_center()
                                .child(when(
                                    move || face.kept.get(),
                                    move || {
                                        button(Variant::Default, Size::Sm, "Forget password")
                                            .on_press(move || face.forget())
                                            .nav_focus_in_trap(2, 40, false, move || {
                                                face.forget();
                                                true
                                            })
                                    },
                                ))
                                .child(when(
                                    move || !face.kept.get(),
                                    move || {
                                        button(Variant::Default, Size::Sm, "Save password for Face ID")
                                            .on_press(move || face.setup.set(true))
                                            .nav_focus_in_trap(2, 40, false, move || {
                                                face.setup.set(true);
                                                true
                                            })
                                    },
                                ))
                        },
                    );
                    view().items_center().gap_2().child(setup).child(action)
                },
            );
            let body = view()
                .flex_1()
                .gap_2()
                .px_2p5()
                .py_2()
                .child(stage)
                .child(face_bar)
                .child(when(
                    move || !full.get(),
                    move || mobile_keyboard_bar(host, looking, remote_controls, input_focused, live_field),
                ))
                .child(when(
                    move || !full.get(),
                    move || {
                        typed_in(host, face, looking, remote_controls, controls_open, input_focused, password_field)
                    },
                ))
                .child(when(
                    move || full.get(),
                    move || {
                        full_screen(
                            host,
                            face,
                            looking,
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
                "Screen",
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
    let shown = move || looking().refused().is_none() && (locked.get() || (is_desktop() && controls_open.get()));
    when(shown, move || {
        let name = move || host.host_name().unwrap_or_else(|| "The computer".into());
        let lock_heading = move || -> SharedString { format!("{} is locked", name()).into() };
        let is_locked = move || locked.get();
        let invites = move || {
            if locked.get() {
                "Its password".to_owned()
            } else if !remote_controls.modifiers().is_empty() {
                "Type a key for shortcut\u{2026}".to_owned()
            } else {
                format!("Type on {}\u{2026}", name())
            }
        };
        let acts = move || if locked.get() { "Unlock" } else { "Type it" };
        let field = secret_field_with_focus(
            "Type on the computer",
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
                icon_button(Icon::ClipboardPaste, "Paste clipboard to remote computer")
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
                icon_button(Icon::Copy, "Copy from remote computer clipboard")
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
                        "Next click will right-click".into()
                    } else {
                        "Click, drag, right-click, scroll, pinch to zoom, or press shortcuts directly".into()
                    }
                };
                label(text, Type::Micro).text_center().text_color(|| theme().muted_foreground)
            },
        );
        let face_id = when(
            move || face.kept.get() && locked.get(),
            move || {
                button(Variant::Primary, Size::Sm, "Unlock with Face ID")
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
                    "Save password for Face ID",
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

/// The picture of the computer's screen filling the window, over everything; on a computer the
/// window takes the whole screen too, and gives it back as it was once this ends, as it does when
/// the window leaves full screen by other means.
#[allow(clippy::too_many_arguments)]
fn full_screen(
    host: Host,
    face: FaceId,
    looking: impl Fn() -> Looking + Copy + 'static,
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
            let picture = screen_picture(
                move || looking().source(),
                move || looking().frame_geometry(),
                remote_controls.zoom(),
                move || remote_controls.mode(),
                remote_controls.cursor(),
                remote_controls.drag_locked(),
                move |action| {
                    if matches!(action, ScreenAction::Focus | ScreenAction::Click { .. }) {
                        input_focused.set(false);
                    }
                    handle_screen_action(host, looking, remote_controls, action, password_field);
                },
                move || looking().size().is_some() && !looking().locked() && !input_focused.get(),
            )
            .bg(|| nsh_base::theme().background.opacity(0.0));
            let under = view()
                .absolute()
                .left_0()
                .right_0()
                .bottom(move || px(16.0 + keyboard_height().0))
                .items_center()
                .px_3()
                .pointer_events(PointerEvents::BoxNone)
                .child(when(
                    move || looking().locked() || (is_desktop() && full_controls.get()),
                    move || {
                        view()
                            .max_w(px(560.0))
                            .w_full()
                            .px_3()
                            .pt_2p5()
                            .pb_1p5()
                            .rounded(|| corner(Corner::Large))
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().card)
                            .shadow_lg()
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
                    move || {
                        !is_desktop()
                            && !looking().locked()
                            && (remote_controls.is_mobile_typing() || input_focused.get())
                    },
                    move || {
                        view()
                            .w_full()
                            .px_2p5()
                            .py_1p5()
                            .rounded(|| corner(Corner::Large))
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().card)
                            .shadow_lg()
                            .child(mobile_keyboard_bar(host, looking, remote_controls, input_focused, live_field))
                    },
                ));
            let body = view()
                .flex_1()
                .relative()
                .child(picture)
                .child(zoom_reset_pill(host, remote_controls))
                .child(clipboard_status_pill(host))
                .child(mobile_thumb_hud(host, looking, remote_controls, input_focused, live_field))
                .child(mobile_guide_overlay(looking, remote_controls))
                .child(under);
            let corner_tools = view()
                .flex_row()
                .gap_2()
                .child(when(
                    move || is_desktop() && !looking().locked(),
                    move || {
                        icon_button(Icon::ClipboardPaste, "Paste clipboard")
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
                        icon_button(Icon::Copy, "Copy remote clipboard")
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
                        icon_button(Icon::Keyboard, "Text & keys")
                            .bg(|| nsh_base::theme().card)
                            .shadow_lg()
                            .on_press(move || full_controls.update(|open| *open = !*open))
                            .nav_focus_in_trap(0, 30, false, move || {
                                full_controls.update(|open| *open = !*open);
                                true
                            })
                    },
                ))
                .child(when(
                    move || !is_desktop() && !looking().locked(),
                    move || {
                        icon_button(Icon::About, "How to control").bg(|| nsh_base::theme().card).shadow_lg().on_press(
                            move || {
                                remote_controls.toggle_guide();
                                haptic(Haptic::Selection);
                            },
                        )
                    },
                ))
                .child(
                    icon_button(Icon::Shrink, "Leave full screen")
                        .bg(|| nsh_base::theme().card)
                        .shadow_lg()
                        .on_press(leave)
                        .nav_focus_in_trap(0, 40, true, move || {
                            leave();
                            true
                        }),
                );
            filling("The computer\u{2019}s screen", corner_tools, body, leave)
        },
    )
}

#[derive(Clone, Copy)]
struct FaceId {
    host: Host,
    kept: Signal<bool>,
    remember: Signal<bool>,
    sent: Stored<Option<String>>,
    setup: Signal<bool>,
}

fn face_id(host: Host) -> FaceId {
    let kept = signal(false);
    if unlock::keeps()
        && let Some(computer) = host.host_id().map(|id| id.0)
    {
        spawn(async move {
            if off_thread(move || unlock::kept(&computer)).await == Some(true) {
                let _ = kept.try_set(true);
            }
        });
    }
    FaceId { host, kept, remember: signal(true), sent: stored(None), setup: signal(false) }
}

impl FaceId {
    fn typed(&self, text: &str, locked: bool) {
        let keeps = unlock::keeps() && !self.kept.get_untracked() && self.remember.get_untracked() && locked;
        self.sent.replace(keeps.then(|| text.to_owned()));
    }

    fn unlocked(&self) {
        if let Some(password) = self.sent.replace(None) {
            self.save(password);
        }
    }

    fn save(&self, password: String) {
        let Some(computer) = self.host.host_id().map(|id| id.0) else { return };
        self.setup.set(false);
        let face = *self;
        spawn(async move {
            match off_thread(move || unlock::keep(&computer, &password)).await {
                Some(Ok(())) => {
                    let _ = face.kept.try_set(true);
                }
                Some(Err(why)) => face.host.say(why),
                None => {}
            }
        });
    }

    fn unlock(&self) {
        let Some(computer) = self.host.host_id().map(|id| id.0) else { return };
        let face = *self;
        spawn(async move {
            match off_thread(move || unlock::recall(&computer, "Unlock your computer")).await {
                Some(Ok(Some(password))) => {
                    if face.host.looking().is_some() {
                        face.host.send_screen_input([Call::Type { text: password }, plain_press(Key::Return)]);
                    }
                }
                Some(Err(why)) => face.host.say(why),
                Some(Ok(None)) | None => {}
            }
        });
    }

    fn forget(&self) {
        self.kept.set(false);
        if let Some(computer) = self.host.host_id().map(|id| id.0) {
            spawn(async move {
                let _ = off_thread(move || unlock::forget(&computer)).await;
            });
        }
    }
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
}
