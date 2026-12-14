use std::rc::Rc;

use alton_proto::{Call, Key};
use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::{desktop::WindowMode, element::desktop::current_window, prelude::*};

use crate::{
    desk::Desk,
    host::{Host, off_thread},
    keybindings::{RemoteMode, RemoteNavZone, remote_focus_scope},
    looking::Looking,
    ui::{
        Corner, Icon, Ink, RemoteFocusable, Size, Type, Variant, animate_popover, button, check_option, corner,
        filling, icon_button, icon_of, ink, label, picker_button, result_frame_with, screen_picture, secret_field,
        small_icon_button, system_menu, waiting_icon_button,
    },
    unlock,
};

const ROW_HEIGHT: f32 = 32.0;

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
                .remote_focus_scoped(RemoteNavZone::Session, row_num, 0, chosen || row_num == 0, move || {
                    pick_host();
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.set_remote_mode(RemoteMode::Session);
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
        remote_focus_scope(
            RemoteNavZone::Session,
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
                    .bg(|| theme().card)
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
                .remote_focus_scoped(crate::keybindings::RemoteNavZone::Session, 0, 400, false, move || {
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
                .child(label(words, Type::Meta).text_center().text_color(|| theme().muted_foreground))
                .child(when(refused, move || {
                    button(Variant::Default, Size::Sm, "Try again")
                        .test_id("screen-try-again")
                        .on_press(move || host.look_at_screen())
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

fn press_screen(host: Host, looking: impl Fn() -> Looking, x: f64, y: f64, password_field: ElementRef) {
    let current = untracked(looking);
    if let Some(click) = current.landing(x, y) {
        host.send_screen_input([click]);
    }
    if current.locked() {
        password_field.focus();
    }
}

fn viewer(desk: Desk, host: Host) -> impl IntoElement {
    let looking = move || host.looking().unwrap_or_default();
    let middle = host_control(desk, host);
    let face = face_id(host);
    let (typing, full) = (signal(false), signal(false));
    let password_field = element_ref();
    let sees = move || looking().refused().is_none();
    let tools = view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .child(when(
            move || looking().asked() && !looking().locked() && sees(),
            move || {
                let words = move || SharedString::from(if looking().whole() { "The question" } else { "Whole screen" });
                button(Variant::Default, Size::Sm, words).on_press(move || host.see_whole_screen(!looking().whole()))
            },
        ))
        .child(when(
            move || sees() && !looking().locked(),
            move || {
                small_icon_button(Icon::Keyboard, || "Type on it".into())
                    .style_when(
                        move || typing.get(),
                        |s| s.bg(|| nsh_base::theme().muted).text_color(|| nsh_base::theme().foreground),
                    )
                    .on_press(move || typing.update(|typing| *typing = !*typing))
            },
        ))
        .child(when(sees, move || {
            small_icon_button(Icon::Expand, || "Full screen".into()).on_press(move || full.set(true))
        }));
    let picture = when(sees, move || {
        screen_picture(
            move || looking().source(),
            move |x, y| press_screen(host, looking, x, y, password_field),
            move |text| host.send_screen_input([Call::Type { text }]),
            move |key| host.send_screen_input([Call::Press { key }]),
            move || !full.get() && looking().size().is_some() && !looking().locked() && !typing.get(),
        )
    });
    let stage = view()
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .bg(|| theme().muted)
        .child(picture)
        .child(screen_status(host, looking));
    let face_bar =
        when(
            move || unlock::keeps() && sees() && !looking().locked() && !typing.get() && !full.get(),
            move || {
                let setup =
                    when(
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
                                button(Variant::Default, Size::Sm, "Cancel").on_press(move || face.setup.set(false)),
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
                                },
                            ))
                            .child(when(
                                move || !face.kept.get(),
                                move || {
                                    button(Variant::Default, Size::Sm, "Save password for Face ID")
                                        .on_press(move || face.setup.set(true))
                                },
                            ))
                    },
                );
                view().items_center().gap_2().child(setup).child(action)
            },
        );
    let was_locked = stored(false);
    effect(move || {
        let locked = looking().locked();
        if was_locked.replace(locked) && !locked {
            face.unlocked();
        }
    });
    let body = view()
        .flex_1()
        .gap_3()
        .px_2p5()
        .py_2()
        .child(stage)
        .child(face_bar)
        .child(when(move || !full.get(), move || typed_in(host, face, looking, typing, password_field)))
        .child(when(move || full.get(), move || full_screen(host, face, looking, typing, full, password_field)));
    result_frame_with(Icon::Screen, "Screen", "", Some(middle), move || host.stop_looking(), tools, Vec::new(), body)
}

/// What is typed on the computer, under the picture of its screen: its password while it is
/// locked, with Face ID where this device keeps it, else what the person chose to type there.
fn typed_in(
    host: Host,
    face: FaceId,
    looking: impl Fn() -> Looking + Copy + 'static,
    typing: Signal<bool>,
    password_field: ElementRef,
) -> impl IntoElement {
    let locked = computed(move || looking().locked());
    let shown = move || looking().refused().is_none() && (locked.get() || typing.get());
    when(shown, move || {
        let name = move || host.host_name().unwrap_or_else(|| "The computer".into());
        let heading = move || -> SharedString {
            if locked.get() { format!("{} is locked", name()).into() } else { format!("Type on {}", name()).into() }
        };
        let glyph = icon_of(move || if locked.get() { Icon::Lock } else { Icon::Keyboard }, 14.0);
        let is_locked = move || locked.get();
        let invites = move || {
            if locked.get() { "Its password".to_owned() } else { "Type letters to send".to_owned() }
        };
        let acts = move || if locked.get() { "Unlock" } else { "Type it" };
        let field = secret_field(
            "Type on the computer",
            invites,
            acts,
            is_locked,
            !face.kept.get_untracked(),
            Some(&password_field),
            move |text| {
                let locked_now = locked.get_untracked();
                face.typed(&text, locked_now);
                if locked_now {
                    host.send_screen_input([Call::Type { text }, Call::Press { key: Key::Return }]);
                } else {
                    host.send_screen_input([Call::Type { text }]);
                }
            },
            Some(move || {
                if !locked.get_untracked() {
                    host.send_screen_input([Call::Press { key: Key::Return }]);
                }
            }),
        );
        let controls = view().flex_row().items_center().justify_center().gap_2().w_full().child(field).child(when(
            move || !locked.get(),
            move || {
                button(Variant::Default, Size::Sm, "Return")
                    .on_press(move || host.send_screen_input([Call::Press { key: Key::Return }]))
            },
        ));
        let face_id = when(
            move || face.kept.get() && locked.get(),
            move || button(Variant::Primary, Size::Sm, "Unlock with Face ID").on_press(move || face.unlock()),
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
            .gap_2()
            .pb_1()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .max_w(relative(1.0))
                    .px_3()
                    .text_color(|| nsh_base::theme().muted_foreground)
                    .child(view().flex_shrink_0().child(glyph))
                    .child(label(heading, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0))),
            )
            .child(controls)
            .child(face_id)
            .child(remember_face)
    })
}

/// The picture of the computer's screen filling the window, over everything; on a computer the
/// window takes the whole screen too, and gives it back as it was once this ends, as it does when
/// the window leaves full screen by other means.
fn full_screen(
    host: Host,
    face: FaceId,
    looking: impl Fn() -> Looking + Copy + 'static,
    typing: Signal<bool>,
    full: Signal<bool>,
    password_field: ElementRef,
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
    let picture = screen_picture(
        move || looking().source(),
        move |x, y| press_screen(host, looking, x, y, password_field),
        move |text| host.send_screen_input([Call::Type { text }]),
        move |key| host.send_screen_input([Call::Press { key }]),
        move || looking().size().is_some() && !looking().locked() && !typing.get(),
    )
    .bg(|| nsh_base::theme().background.opacity(0.0));
    let under = view()
        .absolute()
        .left_0()
        .right_0()
        .bottom(move || px(24.0 + keyboard_height().0))
        .items_center()
        .px_4()
        .pointer_events(PointerEvents::BoxNone)
        .child(typed_in(host, face, looking, typing, password_field));
    let body = view().flex_1().relative().child(picture).child(under);
    let corner = view()
        .flex_row()
        .gap_2()
        .child(when(
            move || !looking().locked(),
            move || {
                icon_button(Icon::Keyboard, "Type on it")
                    .bg(|| nsh_base::theme().card)
                    .shadow_lg()
                    .on_press(move || typing.update(|typing| *typing = !*typing))
            },
        ))
        .child(
            icon_button(Icon::Shrink, "Leave full screen").bg(|| nsh_base::theme().card).shadow_lg().on_press(leave),
        );
    filling("The computer\u{2019}s screen", corner, body, leave)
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
                        face.host.send_screen_input([Call::Type { text: password }, Call::Press { key: Key::Return }]);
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
