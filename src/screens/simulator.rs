use crate::i18n::l;
use crate::i18n::{Tr, tr, tr_args};
use std::{rc::Rc, time::Duration};

use icebow_proto::{Simulator, SimulatorButton, SimulatorId, System};
use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    keybindings::{NavZone, focus_scope},
    simulator::Simulators,
    stage::{Presentation, Stage, Surface, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{
        BarButton, INSTANT, Icon, Ink, MARGIN, NavFocusable, Size, Type, Variant, away_glyph, button as text_button,
        compact, corner_icon_button_of, device_picture, icon_of, ink, label, room_above, room_below, small_icon_button,
        system_menu, tool_button,
    },
};

const HEAD: f32 = 34.0;
const STAGE_HEAD: f32 = 48.0;
const STAGE_PAD_X: f32 = 28.0;
const STAGE_PAD_Y: f32 = 20.0;
const DOCKED_PAD_X: f32 = 16.0;
const DOCKED_PAD_Y: f32 = 14.0;
const DEVICE_RADIUS: f32 = 28.0;
const DOCKED_RADIUS: f32 = 18.0;
const SHAPE: f32 = 9.0 / 19.5;
const SHARP: f32 = 2.0;
const MOST_PIXELS: f32 = 1080.0;
const SCRIM: f32 = 0.85;
const FADE: f32 = 22.0;
const LINGER: Duration = Duration::from_secs(3);

fn kind(system: System) -> &'static str {
    match system {
        System::Ios => "simulator",
        System::Android => "emulator",
    }
}

pub(crate) fn button(stage: Stage, simulators: Simulators) -> impl IntoElement {
    let open = move || stage.has_visible_tab(&SurfaceId::simulator());
    when(
        move || simulators.current().is_some(),
        move || {
            let toggle = move || {
                stage.toggle(SurfaceId::simulator());
            };
            tool_button(Icon::Phone, move || name(simulators), open)
                .mr_1()
                .test_id(KEY)
                .on_press(toggle)
                .nav_focus_scoped(NavZone::Session, 0, 500, false, move || {
                    toggle();
                    true
                })
        },
    )
}

/// The simulator's tool in the system's bar (tablets), for the computer spoken to.
pub(crate) fn bar_button(stage: Stage, simulators: impl Fn() -> Simulators + Copy + 'static) -> BarButton {
    BarButton::new(
        KEY,
        Icon::Phone,
        "monochrome:iphone",
        move || name(simulators()),
        move || {
            stage.toggle(SurfaceId::simulator());
        },
    )
    .shown_when(move || simulators().current().is_some())
    .open_while(move || stage.is_surface_open(&SurfaceId::simulator()), "iphone")
}

pub(crate) const KEY: &str = "simulator-button";

pub(crate) fn name(simulators: Simulators) -> SharedString {
    match simulators.current() {
        Some(simulator) => format!("{} {}", simulator.name, kind(simulator.system)).into(),
        None => tr("app.screens_simulator.simulator"),
    }
}

/// The shown simulator's name, `kind` in type; while several run, it opens a list to show another.
fn picker(simulators: Simulators, kind: Type) -> impl IntoElement {
    let name =
        move || -> SharedString { simulators.current().map(|simulator| simulator.name).unwrap_or_default().into() };
    let several = move || simulators.running().len() > 1;
    let plain = move || {
        label(name, kind).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)).pointer_events(PointerEvents::None)
    };
    let listed = signal(false);
    let menu = move || {
        let pick = move |key: &str| simulators.choose(SimulatorId(key.to_owned()));
        let trigger = crate::ui::pressable()
            .flex_row()
            .items_center()
            .gap_1()
            .min_w(px(0.0))
            .flex_shrink(1.0)
            .px_1p5()
            .py_0p5()
            .rounded(crate::ui::paint::CORNER_SM)
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .accessibility_label(move || Some(tr_args("app.screens_simulator.simulator_name", &[("name", &name())])))
            .test_id("simulator-picker")
            .child(label(name, kind).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
            .child(
                view()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .child(icon_of(|| Icon::ChevronDown, 11.0)),
            );
        if !is_desktop() {
            let items = move || {
                let shown = simulators.current().map(|simulator| simulator.id);
                let entries = simulators.running().into_iter().map(move |simulator| {
                    let chosen = Some(&simulator.id) == shown.as_ref();
                    MenuButtonItem::new(simulator.id.0, simulator.name).checked(chosen)
                });
                vec![MenuButtonItem::section(tr("app.screens_simulator.simulator"), entries).single_selection(true)]
            };
            return system_menu(|| tr("app.screens_simulator.choose_simulator"), items, pick, trigger).into_element();
        }
        let row = move |simulator: ReadSignal<Simulator>, idx: ReadSignal<usize>| {
            let simulator = simulator.get_untracked();
            let row_num = idx.get_untracked().min(u8::MAX as usize) as u8;
            let id = simulator.id.clone();
            let id_remote = id.clone();
            let shown = id.clone();
            let initial_chosen = untracked(|| simulators.current().is_some_and(|current| current.id == shown));
            let chosen = move || simulators.current().is_some_and(|current| current.id == shown);
            let name: SharedString = simulator.name.into();
            let spoken = name.clone();
            crate::ui::pressable()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .h(px(HEAD - 2.0))
                .rounded(crate::ui::paint::CORNER_SM)
                .hover(|s| s.bg(crate::ui::paint::MUTED))
                .accessibility_label(move || Some(spoken.clone()))
                .on_press(move || {
                    listed.set(false);
                    simulators.choose(id.clone());
                })
                .nav_focus_scoped(NavZone::Stage, row_num, 0, initial_chosen || row_num == 0, move || {
                    listed.set(false);
                    simulators.choose(id_remote.clone());
                    true
                })
                .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::Phone, 13.0)))
                .child(label(name, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1))
                .child(when(chosen, || {
                    view().text_color(crate::ui::paint::FOREGROUND).child(icon_of(|| Icon::Check, 13.0))
                }))
        };
        let list = move || {
            focus_scope(
                NavZone::Stage,
                move || listed.get(),
                true,
                Some(Rc::new(move || {
                    listed.set(false);
                    true
                })),
                move || {
                    view()
                        .w(px(240.0))
                        .p_1p5()
                        .gap_0p5()
                        .rounded(crate::ui::paint::CORNER_LG)
                        .border_1()
                        .border_color(crate::ui::paint::BORDER)
                        .bg(crate::ui::paint::CARD)
                        .shadow_lg()
                        .child(
                            label(Tr("app.screens_simulator.simulator"), Type::Meta)
                                .px_2()
                                .py_1()
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(each(move || simulators.running(), |simulator: &Simulator| simulator.id.0.clone(), row))
                },
            )
        };
        let trigger = trigger.nav_focus_scoped(NavZone::Stage, 0, 10, false, move || {
            listed.update(|open| *open = !*open);
            true
        });
        crate::ui::animate_popover(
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
                .child(dynamic(list)),
            Placement::Bottom,
            Align::Start,
        )
        .into_element()
    };
    dynamic(move || if several() { untracked(menu) } else { untracked(plain).into_element() })
}

/// Whether the head shows over the picture on a phone: it does as the simulator opens, and goes a
/// while after it shows, so it covers nothing for long; the tab beside the simulator brings it
/// back or hides it. The Line comes and goes with it, and stays while the Line is `typing`.
#[derive(Clone, Copy)]
struct Head {
    shown: Signal<bool>,
    round: Signal<u32>,
    typing: Memo<bool>,
}

impl Head {
    fn new(open: Memo<bool>, typing: impl Fn() -> bool + 'static) -> Self {
        let head = Self { shown: signal(false), round: signal(0), typing: computed(typing) };
        effect(move || {
            if !head.typing.get() && untracked(|| head.shown.get()) {
                untracked(|| head.show(true));
            }
        });
        effect(move || {
            if open.get() {
                untracked(|| head.show(true));
            }
        });
        head
    }

    fn shown(self) -> bool {
        self.shown.get()
    }

    fn show(self, shown: bool) {
        self.shown.set(shown);
        self.round.update(|round| *round += 1);
        let round = self.round.get_untracked();
        if shown {
            spawn(async move {
                timer(LINGER).await;
                if self.round.try_get() == Some(round) && self.typing.try_get() == Some(false) {
                    let _ = self.shown.try_set(false);
                }
            });
        }
    }

    fn toggle(self) {
        self.show(!self.shown.get_untracked());
    }
}

/// The tab on a phone that shows and hides the simulator's overlay bar (and the Line with it).
fn tab(head: Head) -> impl IntoElement {
    let glyph = move || if head.shown() { Icon::ChevronUp } else { Icon::ChevronDown };
    let name = move || -> SharedString {
        if head.shown() { tr("app.screens_simulator.hide_the_bar") } else { tr("app.screens_simulator.show_the_bar") }
    };
    corner_icon_button_of(glyph, name).on_press(move || head.toggle()).test_id("simulator-tab")
}

fn phone_head(stage: Stage, simulators: Simulators, head: Head) -> impl IntoElement {
    let android = move || simulators.current().is_some_and(|simulator| simulator.system == System::Android);
    let tool = |glyph: Icon, name: &'static str| small_icon_button(glyph, l(name));
    let back = move || {
        tool(Icon::Back, "app.line_file_browser.back").on_press(move || simulators.press(SimulatorButton::Back))
    };
    let bar_h = crate::ui::touch_target().max(HEAD);
    let tools = view()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(bar_h))
        .pl_3()
        .pr_1p5()
        .pointer_events(PointerEvents::BoxNone)
        .child(view().flex_row().flex_1().min_w(px(0.0)).child(picker(simulators, Type::Meta)))
        .child(when(android, back))
        .child(tool(Icon::Home, "app.screens_simulator.home").on_press(move || simulators.press(SimulatorButton::Home)))
        .child(
            tool(away_glyph(), "app.screens_simulator.hide_the_simulator")
                .on_press(move || stage.close_surface(&SurfaceId::simulator())),
        );
    view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .h(px(bar_h + FADE))
        .bg_linear_to_b()
        .gradient_from(|| theme().background.opacity(SCRIM))
        .gradient_via(|| theme().background.opacity(SCRIM * 0.8))
        .gradient_via_position(Percentage(0.55))
        .gradient_to(|| theme().background.opacity(0.0))
        .pointer_events(move || if head.shown() { PointerEvents::BoxNone } else { PointerEvents::None })
        .opacity(move || if head.shown() { 1.0_f32 } else { 0.0 })
        .transition_all()
        .duration(INSTANT)
        .ease_out()
        .child(tools)
}

fn says(simulators: Simulators) -> impl IntoElement {
    let refused = move || simulators.refusal().is_some();
    let words = move || -> SharedString {
        if let Some(why) = simulators.refusal() {
            return why;
        }
        let name = simulators.current().map(|simulator| simulator.name).unwrap_or_default();
        tr_args("app.screens_looking.asking_for_a_picture_of_name", &[("name", &name)])
    };
    let showing = move || !refused() && !simulators.source().is_empty();
    when(
        move || !showing(),
        move || {
            view()
                .absolute()
                .inset(px(0.0))
                .items_center()
                .justify_center()
                .gap_2()
                .p_3()
                .bg(crate::ui::paint::MUTED)
                .child(label(words, Type::Meta).text_center().text_pretty().text_color(crate::ui::paint::MUTED_FG))
                .child(when(refused, move || {
                    text_button(Variant::Default, Size::Sm, tr("common.try_again"))
                        .on_press(move || simulators.try_again())
                        .nav_focus_scoped(NavZone::Stage, 1, 10, true, move || {
                            simulators.try_again();
                            true
                        })
                }))
        },
    )
}

/// The picture's room. Fitted to a narrow window's width, it is as tall as the picture at that
/// width, and what of it the window has no room for is cut off at the bottom.
fn screen_body(simulators: Simulators, fitted_height: impl Fn() -> Option<f32> + Copy + 'static) -> impl IntoElement {
    let sharpen = move |bounds: &Bounds<Points>| {
        simulators.sharpen((bounds.size.width.0 * SHARP).min(MOST_PIXELS).round() as u32);
    };
    view()
        .flex_1()
        .min_h(px(0.0))
        .style_when(move || fitted_height().is_some(), |s| s.flex_none())
        .h(move || fitted_height().map_or(auto(), |height| Length::from(px(height))))
        .relative()
        .on_layout(sharpen)
        .child(
            device_picture(
                move || simulators.source(),
                move |from, to| simulators.touched(from, to),
                move |at, ms| simulators.held(at, ms),
                move |from, to, hold_ms| simulators.dragged(from, to, hold_ms),
            )
            .test_id("simulator-screen"),
        )
        .child(says(simulators))
}

/// Fits a device of aspect ratio `shape` (width / height) inside a stage of `(room_w, room_h)`
/// with comfortable padding on all sides.
fn fit_device_frame(room_w: f32, room_h: f32, shape: f32) -> (f32, f32) {
    fit_device_frame_padded(room_w, room_h, shape, STAGE_PAD_X, STAGE_PAD_Y, 160.0, 200.0)
}

fn fit_device_frame_padded(
    room_w: f32,
    room_h: f32,
    shape: f32,
    pad_x: f32,
    pad_y: f32,
    min_w: f32,
    min_h: f32,
) -> (f32, f32) {
    let avail_w = (room_w - 2.0 * pad_x).max(min_w.min(room_w.max(1.0)));
    let avail_h = (room_h - 2.0 * pad_y).max(min_h.min(room_h.max(1.0)));
    let shape = shape.clamp(0.25, 2.5);
    let by_height_w = avail_h * shape;
    if by_height_w <= avail_w {
        (by_height_w.round(), avail_h.round())
    } else {
        (avail_w.round(), (avail_w / shape).round())
    }
}

/// Top toolbar shown in fullscreen studio stage mode: always visible, quiet, never overlapping the device.
fn stage_bar(stage: Stage, simulators: Simulators) -> impl IntoElement {
    let system_badge = move || -> SharedString {
        match simulators.current().map(|s| s.system) {
            Some(System::Ios) => "iOS".into(),
            Some(System::Android) => "Android".into(),
            None => SharedString::default(),
        }
    };
    let android = move || simulators.current().is_some_and(|simulator| simulator.system == System::Android);
    let tool = |glyph: Icon, label_text: &'static str| small_icon_button(glyph, l(label_text)).rounded_full();
    let back = move || {
        tool(Icon::Back, "app.line_file_browser.back")
            .on_press(move || simulators.press(SimulatorButton::Back))
            .nav_focus_scoped(NavZone::Stage, 0, 400, false, move || {
                simulators.press(SimulatorButton::Back);
                true
            })
    };
    let controls = view()
        .flex_row()
        .items_center()
        .gap_1()
        .p_1()
        .rounded_full()
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .shadow_sm()
        .child(when(android, back))
        .child(
            tool(Icon::Home, "app.screens_simulator.home")
                .on_press(move || simulators.press(SimulatorButton::Home))
                .nav_focus_scoped(NavZone::Stage, 0, 420, true, move || {
                    simulators.press(SimulatorButton::Home);
                    true
                }),
        )
        .child(
            tool(Icon::StageDock, "app.screens_simulator.back_to_a_window")
                .on_press(move || stage.toggle_full())
                .nav_focus_scoped(NavZone::Stage, 0, 440, false, move || {
                    stage.toggle_full();
                    true
                }),
        )
        .child(
            tool(Icon::Close, "app.screens_simulator.hide_the_simulator")
                .on_press(move || stage.close_surface(&SurfaceId::simulator()))
                .nav_focus_scoped(NavZone::Stage, 0, 460, false, move || {
                    stage.close_surface(&SurfaceId::simulator());
                    true
                }),
        );
    let title = view()
        .flex_row()
        .flex_1()
        .items_center()
        .gap_2()
        .min_w(px(0.0))
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::Phone, 15.0)))
        .child(picker(simulators, Type::Step))
        .child(when(
            move || !system_badge().is_empty(),
            move || {
                view()
                    .flex_shrink_0()
                    .px_1p5()
                    .py(px(1.0))
                    .rounded_full()
                    .bg(crate::ui::paint::CARD)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .child(label(system_badge, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
            },
        ));
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap_3()
        .h(px(STAGE_HEAD))
        .px_4()
        .child(title)
        .child(controls.flex_shrink_0())
}

/// Tabletop presentation (`FoldPosture::Tabletop` when Simulator is not already in a Stage
/// vertical split): places the live simulator display strictly in the upper half above `hinge_top`,
/// a non-interactive hinge spacer of `hinge_height()`, and touch-friendly device controls below
/// `hinge_bottom`.
fn tabletop_view(stage: Stage, simulators: Simulators, full: bool, owns_chrome: bool) -> impl IntoElement {
    let root_ref = element_ref();
    let root_top_y = signal(0.0_f32);
    nsh_core::element::watch_measure(
        move || root_ref.node(),
        move |m: &Measurement, _root: nsh_core::Size<Points>| {
            let y = m.page.y.0;
            if (root_top_y.get_untracked() - y).abs() > 0.5 {
                root_top_y.set(y);
            }
        },
    );
    let top_h = move || match crate::ui::fold_posture() {
        crate::ui::FoldPosture::Tabletop { hinge_top, .. } => (hinge_top - root_top_y.get()).max(160.0),
        _ => 320.0,
    };
    let hinge_h = move || crate::ui::fold_posture().hinge_height();
    let shape = move || simulators.size().map_or(SHAPE, |(w, h)| (w / h.max(1.0)) as f32);
    let screen_room = signal(nsh_core::Size::<Points>::default());
    let frame_size = move || {
        let size = screen_room.get();
        if size.width.0 <= 1.0 || size.height.0 <= 1.0 {
            return (0.0, 0.0);
        }
        fit_device_frame_padded(size.width.0, size.height.0, shape(), DOCKED_PAD_X, 12.0, 100.0, 120.0)
    };
    let device = view()
        .w(move || {
            let (w, _) = frame_size();
            if w > 0.0 { Length::from(px(w)) } else { auto() }
        })
        .h(move || {
            let (_, h) = frame_size();
            if h > 0.0 { Length::from(px(h)) } else { auto() }
        })
        .rounded(px(DOCKED_RADIUS))
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .shadow_lg()
        .overflow_hidden()
        .child(screen_body(simulators, || None));
    let upper = view()
        .flex_none()
        .style_with(move |s| s.basis(px(top_h())))
        .min_h(px(0.0))
        .items_center()
        .justify_center()
        .overflow_hidden()
        .test_id("simulator-tabletop-screen")
        .on_layout(move |bounds: &Bounds<Points>| {
            if screen_room.get_untracked() != bounds.size {
                screen_room.set(bounds.size);
            }
        })
        .child(device);
    let hinge = view()
        .flex_shrink_0()
        .style_with(move |s| s.h(px(hinge_h())))
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .test_id("simulator-tabletop-hinge");
    let android = move || simulators.current().is_some_and(|s| s.system == System::Android);
    let tool = |glyph: Icon, name: &'static str| small_icon_button(glyph, l(name));
    let controls_row = view()
        .flex_row()
        .items_center()
        .gap_2()
        .p_1p5()
        .rounded_full()
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .shadow_sm()
        .child(when(android, move || {
            tool(Icon::Back, "app.line_file_browser.back")
                .on_press(move || simulators.press(SimulatorButton::Back))
                .nav_focus_scoped(NavZone::Stage, 0, 400, false, move || {
                    simulators.press(SimulatorButton::Back);
                    true
                })
        }))
        .child(
            tool(Icon::Home, "app.screens_simulator.home")
                .test_id("simulator-tabletop-home")
                .on_press(move || simulators.press(SimulatorButton::Home))
                .nav_focus_scoped(NavZone::Stage, 0, 420, true, move || {
                    simulators.press(SimulatorButton::Home);
                    true
                }),
        )
        .child(when(
            move || full,
            move || {
                tool(Icon::StageDock, "app.screens_simulator.back_to_a_window")
                    .on_press(move || stage.toggle_full())
                    .nav_focus_scoped(NavZone::Stage, 0, 440, false, move || {
                        stage.toggle_full();
                        true
                    })
            },
        ))
        .child(when(
            move || owns_chrome,
            move || {
                tool(Icon::Close, "app.screens_simulator.hide_the_simulator")
                    .on_press(move || stage.close_surface(&SurfaceId::simulator()))
                    .nav_focus_scoped(NavZone::Stage, 0, 460, false, move || {
                        stage.close_surface(&SurfaceId::simulator());
                        true
                    })
            },
        ));
    let lower = view()
        .flex_1()
        .min_h(px(0.0))
        .items_center()
        .justify_center()
        .gap_3()
        .px_4()
        .py_3()
        .bg(crate::ui::paint::BACKGROUND)
        .test_id("simulator-tabletop-controls")
        .child(when(
            move || owns_chrome,
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::Phone, 15.0)))
                    .child(picker(simulators, Type::Step))
            },
        ))
        .child(controls_row);
    view()
        .element_ref(&root_ref)
        .flex_1()
        .min_h(px(0.0))
        .bg(|| ink(Ink::Stage))
        .overflow_hidden()
        .child(upper)
        .child(hinge)
        .child(lower)
}

/// Studio fullscreen presentation (`Presentation::Full`).
fn full_stage_view(stage: Stage, simulators: Simulators) -> impl IntoElement {
    let shape = move || simulators.size().map_or(SHAPE, |(w, h)| (w / h.max(1.0)) as f32);
    let stage_room = signal(nsh_core::Size::<Points>::default());
    let stage_frame = move || {
        let size = stage_room.get();
        fit_device_frame(size.width.0, size.height.0, shape())
    };
    let device = view()
        .w(move || px(stage_frame().0))
        .h(move || px(stage_frame().1))
        .rounded(px(DEVICE_RADIUS))
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .shadow_2xl()
        .overflow_hidden()
        .child(screen_body(simulators, || None));
    let stage_area = view()
        .flex_1()
        .min_h(px(0.0))
        .items_center()
        .justify_center()
        .on_layout(move |bounds: &Bounds<Points>| {
            if stage_room.get_untracked() != bounds.size {
                stage_room.set(bounds.size);
            }
        })
        .child(device);
    view()
        .flex_1()
        .min_h(px(0.0))
        .bg(|| ink(Ink::Stage))
        .overflow_hidden()
        .child(stage_bar(stage, simulators))
        .child(stage_area)
}

/// Docked / split / narrow desktop presentation: calm framed device centered inside the Stage pane.
fn docked_view(simulators: Simulators) -> impl IntoElement {
    let shape = move || simulators.size().map_or(SHAPE, |(w, h)| (w / h.max(1.0)) as f32);
    let room = signal(nsh_core::Size::<Points>::default());
    let frame_size = move || {
        let size = room.get();
        if size.width.0 <= 1.0 || size.height.0 <= 1.0 {
            return (0.0, 0.0);
        }
        fit_device_frame_padded(size.width.0, size.height.0, shape(), DOCKED_PAD_X, DOCKED_PAD_Y, 120.0, 140.0)
    };
    let device = view()
        .w(move || {
            let (w, _) = frame_size();
            if w > 0.0 { Length::from(px(w)) } else { auto() }
        })
        .h(move || {
            let (_, h) = frame_size();
            if h > 0.0 { Length::from(px(h)) } else { auto() }
        })
        .rounded(px(DOCKED_RADIUS))
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .shadow_lg()
        .overflow_hidden()
        .child(screen_body(simulators, || None));
    view()
        .flex_1()
        .min_h(px(0.0))
        .items_center()
        .justify_center()
        .bg(|| ink(Ink::Stage))
        .overflow_hidden()
        .on_layout(move |bounds: &Bounds<Points>| {
            if room.get_untracked() != bounds.size {
                room.set(bounds.size);
            }
        })
        .child(device)
}

/// Phone full-width presentation: fills across the phone with an auto-hiding bar + tab that
/// reveals and hides the Line underneath.
fn phone_sheet_view(ctx: SurfaceContext, simulators: Simulators) -> impl IntoElement {
    let room = signal(nsh_core::Size::<Points>::default());
    let below = room_below();
    let over = room_above();
    let shape = move || simulators.size().map_or(SHAPE, |(w, h)| (w / h.max(1.0)) as f32);
    let shown_head = Head::new(ctx.active, move || ctx.field.is_focused());
    // Opening the simulator sheet releases any prior focus from the Line (e.g. right after
    // tapping New session, which now batches cleanly and focuses the composer) so the bar
    // auto-hides until the person actually taps into the Line again.
    effect(move || {
        if ctx.active.get() {
            untracked(|| ctx.field.blur());
        }
    });
    let covers = move || !shown_head.shown();
    let covering = computed(move || covers() && ctx.active.get());
    effect(move || {
        let covering = covering.get();
        untracked(|| ctx.field.covered(covering));
    });
    let top_at = move || over();
    let bottom_at = move || if covers() { 0.0 } else { below() };
    let picture_height = move || room.with(|r| r.width.0) / shape();
    let fitted_height = move || Some(picture_height());
    let height = move || {
        let avail = room.with(|r| r.height.0) - top_at() - bottom_at();
        Length::from(px(picture_height().min(avail.max(0.0))))
    };
    let tab_left = signal(false);
    let tab_top = signal(true);
    let tab_drag_x = animated_value(0.0);
    let tab_drag_y = animated_value(0.0);
    let card_size = signal(nsh_core::Size::<Points>::default());
    let toggle_tab = view()
        .absolute()
        .style_with(move |s| {
            let s = if tab_left.get() { s.left(px(MARGIN)) } else { s.right(px(MARGIN)) };
            if covers() && tab_top.get() {
                s.top(px(MARGIN))
            } else {
                let inset = if covers() { safe_area().bottom.0 } else { 0.0 };
                s.bottom(px(MARGIN + inset))
            }
        })
        .style_when(covers, |s| s.opacity(0.76))
        .bind_translate_x(&tab_drag_x)
        .bind_translate_y(&tab_drag_y)
        .pan_values(Some(&tab_drag_x), Some(&tab_drag_y))
        .pan_activation(PanActivation::default().active_offset_x(px(8.0)).active_offset_y(px(8.0)))
        .on_pan_end(move |event: &PanEvent| {
            let dx = event.value_x.unwrap_or(event.translation.x.0);
            let dy = event.value_y.unwrap_or(event.translation.y.0);
            let sz = card_size.get_untracked();
            let w = sz.width.0.max(240.0);
            let h = sz.height.0.max(240.0);
            let cur_x = if tab_left.get_untracked() { MARGIN + 22.0 } else { w - MARGIN - 22.0 };
            let cur_y = if untracked(covers) && tab_top.get_untracked() { MARGIN + 22.0 } else { h - MARGIN - 22.0 };
            tab_left.set(cur_x + dx + event.velocity_x * 0.12 < w * 0.5);
            if untracked(covers) {
                tab_top.set(cur_y + dy + event.velocity_y * 0.12 < h * 0.5);
            }
            tab_drag_x.set(0.0);
            tab_drag_y.set(0.0);
        })
        .child(tab(shown_head));
    let sheet_card = view()
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .top(move || px(top_at()))
        .h(height)
        .bg(crate::ui::paint::BACKGROUND)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .overflow_hidden()
        .on_layout(move |bounds: &Bounds<Points>| {
            if card_size.get_untracked() != bounds.size {
                card_size.set(bounds.size);
            }
        })
        .test_id("simulator")
        .child(screen_body(simulators, fitted_height))
        .child(phone_head(ctx.stage, simulators, shown_head))
        .child(toggle_tab);
    view()
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .pointer_events(PointerEvents::BoxNone)
        .on_layout(move |bounds: &Bounds<Points>| {
            if room.get_untracked() != bounds.size {
                room.set(bounds.size);
            }
        })
        .child(sheet_card)
}

/// Simulator registered as a built-in [`Surface`] inside the Right Stage.
pub(crate) struct SimulatorSurface {
    desk: Desk,
}

impl SimulatorSurface {
    pub(crate) fn new(desk: Desk) -> Self {
        Self { desk }
    }
}

fn is_tabletop_unsplit(presentation: Presentation) -> bool {
    matches!(crate::ui::fold_posture(), crate::ui::FoldPosture::Tabletop { .. })
        && !matches!(presentation, Presentation::SplitTop | Presentation::SplitBottom)
}

impl Surface for SimulatorSurface {
    fn spec(&self) -> SurfaceSpec {
        let desk = self.desk;
        let title = computed(move || -> SharedString {
            desk.current()
                .simulators()
                .current()
                .map(|sim| SharedString::from(sim.name))
                .unwrap_or_else(|| tr("app.screens_simulator.simulator"))
        });
        SurfaceSpec {
            id: SurfaceId::simulator(),
            scope: SurfaceScope::Host,
            title,
            close_label: computed(|| tr("app.screens_simulator.hide_the_simulator")),
            icon: Icon::Phone,
            symbol: "iphone",
            min_width: 320.0,
            can_split_bottom: false,
            keep_alive: true,
            available: computed(move || desk.current().simulators().current().is_some()),
            badge: computed(|| None),
        }
    }

    fn owns_chrome(&self, presentation: Presentation) -> bool {
        match presentation {
            Presentation::Full => true,
            Presentation::Sheet => compact() && !is_desktop(),
            Presentation::Docked | Presentation::SplitTop | Presentation::SplitBottom => false,
        }
    }

    fn needs_sub_header(&self, _ctx: SurfaceContext) -> bool {
        true
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let leading = dynamic(move || {
            let simulators = desk.current().simulators();
            untracked(|| {
                view()
                    .flex_row()
                    .flex_1()
                    .min_w(px(0.0))
                    .items_center()
                    .gap_1()
                    .pl_1p5()
                    .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::Phone, 13.0)))
                    .child(picker(simulators, Type::Meta))
                    .into_element()
            })
        });
        Some(leading.into_element())
    }

    fn header_tools_visible(&self, ctx: SurfaceContext) -> bool {
        !is_tabletop_unsplit(ctx.presentation.get())
    }

    fn header_tools(&self, ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let simulators = move || desk.current().simulators();
        let android = move || simulators().current().is_some_and(|s| s.system == System::Android);
        let tool = |glyph: Icon, name: &'static str| small_icon_button(glyph, l(name));
        let back = move || {
            tool(Icon::Back, "app.line_file_browser.back")
                .on_press(move || simulators().press(SimulatorButton::Back))
                .nav_focus_scoped(NavZone::Stage, 0, 400, false, move || {
                    simulators().press(SimulatorButton::Back);
                    true
                })
        };
        let pres = ctx.presentation;
        Some(
            when(
                move || !is_tabletop_unsplit(pres.get()),
                move || {
                    view().flex_row().items_center().gap_1().child(when(android, back)).child(
                        tool(Icon::Home, "app.screens_simulator.home")
                            .on_press(move || simulators().press(SimulatorButton::Home))
                            .nav_focus_scoped(NavZone::Stage, 0, 420, true, move || {
                                simulators().press(SimulatorButton::Home);
                                true
                            }),
                    )
                },
            )
            .into_element(),
        )
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let prev_host = stored(None::<Host>);

        // Pause JPEG polling when hidden/inactive or app is backgrounded and resume immediately when visible.
        effect(move || {
            let host = desk.current();
            let active = ctx.active.get() && lifecycle() != nsh_core::platform::Lifecycle::Background;
            untracked(|| {
                if let Some(prev) = prev_host.get()
                    && prev != host
                {
                    prev.simulators().set_active(false);
                }
                prev_host.replace(Some(host));
                host.simulators().set_active(active);
            });
        });

        let mode_key = computed(move || {
            let pres = ctx.presentation.get();
            let host = desk.current();
            let phone = pres == Presentation::Sheet && compact() && !is_desktop();
            let owns_chrome = pres == Presentation::Full || phone;
            let tabletop = is_tabletop_unsplit(pres);
            (host, pres == Presentation::Full, phone, owns_chrome, tabletop)
        });

        dynamic(move || {
            let (host, full, phone, owns_chrome, tabletop) = mode_key.get();
            let simulators = host.simulators();
            if tabletop {
                untracked(|| tabletop_view(ctx.stage, simulators, full, owns_chrome).into_element())
            } else if full {
                untracked(|| full_stage_view(ctx.stage, simulators).into_element())
            } else if phone {
                untracked(|| phone_sheet_view(ctx, simulators).into_element())
            } else {
                untracked(|| docked_view(simulators).into_element())
            }
        })
        .into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_device_frame_preserves_aspect_ratio_inside_stage() {
        let (w, h) = fit_device_frame(1194.0, 780.0, 9.0 / 19.5);
        assert_eq!(h, 740.0);
        assert_eq!(w, (740.0_f32 * (9.0 / 19.5)).round());

        let (w2, h2) = fit_device_frame(400.0, 900.0, 1.0);
        assert_eq!(w2, 344.0);
        assert_eq!(h2, 344.0);
    }

    #[test]
    fn tabletop_pose_places_simulator_display_above_fold_and_controls_below_fold() -> Result<(), String> {
        use nsh_core::platform::{Idiom, Os, ReservedRegion, ReservedRegionKind, ReservedRegions, SizeClass};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn TabletopSimBench() -> impl IntoElement {
            let root = std::env::temp_dir().join(format!("icebow-sim-tabletop-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&root);
            let desk = Desk::test_with_homes(std::slice::from_ref(&root));
            let host = untracked(|| desk.hosts())[0];
            let simulators = host.simulators();
            let stage = desk.stage();
            cleanup(move || {
                host.end();
                let _ = std::fs::remove_dir_all(&root);
            });
            view().flex_1().child(tabletop_view(stage, simulators, false, true))
        }

        let mut config = EngineConfig::new(Root::of::<TabletopSimBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        config.environment.horizontal_size_class = Some(SizeClass::Regular);
        config.environment.vertical_size_class = Some(SizeClass::Regular);
        config.viewport = nsh_core::Size::new(Points(669.0), Points(951.0));
        config.environment.reserved_regions = ReservedRegions::new([ReservedRegion::new(
            ReservedRegionKind::Division,
            Bounds::new(Point::new(Points(0.0), Points(465.0)), nsh_core::Size::new(Points(669.0), Points(21.0))),
        )]);
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        app.wait_for("id:simulator-tabletop-screen")?;
        app.wait_for("id:simulator-tabletop-hinge")?;
        app.wait_for("id:simulator-tabletop-controls")?;

        let screen_bounds = app.screen().layout("id:simulator-tabletop-screen")?.ok_or("no screen")?.bounds;
        let hinge_bounds = app.screen().layout("id:simulator-tabletop-hinge")?.ok_or("no hinge")?.bounds;
        let controls_bounds = app.screen().layout("id:simulator-tabletop-controls")?.ok_or("no controls")?.bounds;

        assert!(
            screen_bounds.origin.y.0 + screen_bounds.size.height.0 <= 466.0,
            "simulator display must stay above hinge_top (465): {screen_bounds:?}"
        );
        assert!(
            (hinge_bounds.size.height.0 - 21.0).abs() <= 1.0,
            "simulator tabletop hinge spacer must be 21pt: {hinge_bounds:?}"
        );
        assert!(
            controls_bounds.origin.y.0 >= 485.0,
            "simulator controls must sit below hinge_bottom (486): {controls_bounds:?}"
        );
        Ok(())
    }
}
