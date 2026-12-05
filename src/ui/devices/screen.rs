use std::time::Duration;

use alton_proto::Key;
use nsh_base::{input, theme};
use nsh_core::{AutoFill, KeyCapture, KeyEvent, ObjectPosition, element::ImageSrc, prelude::*};

use crate::ui::{
    button::commit_icon_button,
    icons::Icon,
    motion,
    tokens::{self, Ink, ink},
};

const HOLD_AFTER: Duration = Duration::from_millis(450);
const HOLD_MOVED: f64 = 0.02;
const HOLD_RING: f32 = 36.0;
const ORIGIN_DOT: f32 = 10.0;

fn pictures_of(source: impl Fn() -> SharedString + Copy + 'static) -> Signal<Pictures> {
    let pictures = signal(Pictures::default());
    let newest = computed(source);
    effect(move || {
        let newest = newest.get();
        pictures.update(|pictures| pictures.arrived(newest));
    });
    pictures
}

fn places(pictures: Signal<Pictures>) -> View {
    let place = move |at: usize| {
        let source = computed(move || pictures.with(|pictures| pictures.source(at)));
        when(
            move || source.with(|source| !source.is_empty()),
            move || {
                image(move || ImageSrc::from(source.get()))
                    .object_fit(ResizeMode::Contain)
                    .absolute()
                    .inset(px(0.0))
                    .style_when(move || !pictures.with(|pictures| pictures.shows(at)), |s| s.opacity(0.0))
                    .on_load(move |size: &Size<DevicePixels>| {
                        let size = Size::new(Points(size.width.0 as f32), Points(size.height.0 as f32));
                        pictures.update(|pictures| pictures.loaded(at, size));
                    })
            },
        )
    };
    view().absolute().inset(px(0.0)).child(place(0)).child(place(1))
}

fn share(pictures: Signal<Pictures>, room: Size<Points>, at: Point<Points>) -> Option<(f64, f64)> {
    let natural = pictures.with_untracked(Pictures::shown_size)?;
    let shown = ResizeMode::Contain.fit(natural, room, ObjectPosition::CENTER);
    if shown.size.width.0 <= 0.0 || shown.size.height.0 <= 0.0 {
        return None;
    }
    let x = f64::from((at.x.0 - shown.origin.x.0) / shown.size.width.0);
    let y = f64::from((at.y.0 - shown.origin.y.0) / shown.size.height.0);
    Some((x, y))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteKey {
    Text(String),
    Key(Key),
}

/// Maps a hardware key press on the remote screen view to either a printable character or a
/// control key to forward to the remote computer. Ignores Cmd/Ctrl shortcuts so local window
/// shortcuts stay local.
pub fn remote_key(event: &KeyEvent) -> Option<RemoteKey> {
    if event.modifiers.cmd || event.modifiers.ctrl {
        return None;
    }
    match event.key.as_str() {
        "Enter" => Some(RemoteKey::Key(Key::Return)),
        "Backspace" => Some(RemoteKey::Key(Key::Delete)),
        "Tab" => Some(RemoteKey::Key(Key::Tab)),
        "ArrowLeft" => Some(RemoteKey::Key(Key::Left)),
        "ArrowRight" => Some(RemoteKey::Key(Key::Right)),
        "ArrowUp" => Some(RemoteKey::Key(Key::Up)),
        "ArrowDown" => Some(RemoteKey::Key(Key::Down)),
        key => {
            let mut chars = key.chars();
            let first = chars.next()?;
            (chars.next().is_none() && !first.is_control()).then(|| RemoteKey::Text(key.to_owned()))
        }
    }
}

/// The computer's screen, pressed where it shows and accepting direct hardware keyboard input
/// while `take_keys` is true. Each new picture loads out of sight and takes the place of the one
/// shown once it has loaded, so the screen never goes blank between two pictures, whatever the
/// platform keeps of the one before.
pub fn screen_picture(
    source: impl Fn() -> SharedString + Copy + 'static,
    on_press: impl Fn(f64, f64) + Copy + 'static,
    on_type: impl Fn(String) + Copy + 'static,
    on_key: impl Fn(Key) + Copy + 'static,
    take_keys: impl Fn() -> bool + Copy + 'static,
) -> View {
    let room = signal(Size::<Points>::default());
    let pictures = pictures_of(source);
    let surface = element_ref();
    let taking = computed(take_keys);
    effect(move || {
        if taking.get() {
            surface.focus();
        }
    });
    let pressed = move |press: &PressEvent| {
        if taking.get_untracked() {
            surface.focus();
        }
        if let Some((x, y)) = share(pictures, room.get_untracked(), press.position) {
            on_press(x, y);
        }
    };
    let keyed = move |event: &KeyEvent| {
        if !taking.get_untracked() {
            return;
        }
        match remote_key(event) {
            Some(RemoteKey::Text(text)) => on_type(text),
            Some(RemoteKey::Key(key)) => on_key(key),
            None => {}
        }
    };
    view()
        .element_ref(&surface)
        .flex_1()
        .min_h(px(0.0))
        .bg(|| theme().muted)
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label("The computer\u{2019}s screen")
        .focusable(move || taking.get())
        .capture_keys(move || if taking.get() { KeyCapture::All } else { KeyCapture::None })
        .on_layout(move |bounds: &Bounds<Points>| room.set(bounds.size))
        .on_press(pressed)
        .on_key_down(keyed)
        .child(places(pictures))
}

#[derive(Clone, Copy, PartialEq)]
struct Press {
    at: Point<Points>,
    began_ms: f64,
    hold_round: Option<u64>,
    engaged: bool,
    dragged: bool,
    hold_elapsed_ms: Option<f64>,
}

fn inside((x, y): (f64, f64)) -> bool {
    (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)
}

fn moved_far((x, y): (f64, f64), (to_x, to_y): (f64, f64)) -> bool {
    (to_x - x).hypot(to_y - y) >= HOLD_MOVED
}

fn clamp_ms(ms: f64) -> u32 {
    ms.round().clamp(0.0, f64::from(u32::MAX)) as u32
}

fn origin_mark(at: Signal<Point<Points>>, shown: Signal<bool>) -> impl IntoElement {
    let half = ORIGIN_DOT / 2.0;
    let dot = view()
        .size_full()
        .rounded_full()
        .border_1()
        .border_color(|| ink(Ink::Scrim).opacity(0.45))
        .bg(|| ink(Ink::ScrimForeground).opacity(0.85))
        .opacity(move || if shown.get() { 1.0_f32 } else { 0.0 })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out();
    view()
        .absolute()
        .left(move || px(at.get().x.0 - half))
        .top(move || px(at.get().y.0 - half))
        .w(px(ORIGIN_DOT))
        .h(px(ORIGIN_DOT))
        .pointer_events(PointerEvents::None)
        .child(dot)
}

fn hold_mark(at: Signal<Point<Points>>, shown: Signal<bool>) -> impl IntoElement {
    let half = HOLD_RING / 2.0;
    let ring = view()
        .size_full()
        .rounded_full()
        .border_2()
        .border_color(|| ink(Ink::ScrimForeground).opacity(0.9))
        .bg(|| ink(Ink::Scrim).opacity(0.28))
        .shadow_sm()
        .opacity(move || if shown.get() { 1.0_f32 } else { 0.0 })
        .scale(move || if shown.get() || reduce_motion() { 1.0_f32 } else { 0.72 })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out();
    view()
        .absolute()
        .left(move || px(at.get().x.0 - half))
        .top(move || px(at.get().y.0 - half))
        .w(px(HOLD_RING))
        .h(px(HOLD_RING))
        .pointer_events(PointerEvents::None)
        .child(ring)
}

pub fn device_picture(
    source: impl Fn() -> SharedString + Copy + 'static,
    on_touch: impl Fn((f64, f64), (f64, f64)) + Copy + 'static,
    on_hold: impl Fn((f64, f64), u32) + Copy + 'static,
    on_drag: impl Fn((f64, f64), (f64, f64), u32) + Copy + 'static,
) -> View {
    device_picture_with(pictures_of(source), on_touch, on_hold, on_drag)
}

fn device_picture_with(
    pictures: Signal<Pictures>,
    on_touch: impl Fn((f64, f64), (f64, f64)) + Copy + 'static,
    on_hold: impl Fn((f64, f64), u32) + Copy + 'static,
    on_drag: impl Fn((f64, f64), (f64, f64), u32) + Copy + 'static,
) -> View {
    let room = signal(Size::<Points>::default());
    let press = signal(None::<Press>);
    let round = signal(0_u64);
    let mark_at = signal(Point::<Points>::default());
    let mark_shown = signal(false);
    let origin_at = signal(Point::<Points>::default());
    let origin_shown = signal(false);

    let granted = move |event: &ResponderEvent| {
        let at = event.location;
        round.update(|n| *n += 1);
        let this = round.get_untracked();
        mark_shown.set(false);
        origin_shown.set(false);
        let on_screen = share(pictures, room.get_untracked(), at).is_some_and(inside);
        press.set(Some(Press {
            at,
            began_ms: event.timestamp,
            hold_round: on_screen.then_some(this),
            engaged: false,
            dragged: false,
            hold_elapsed_ms: None,
        }));
        if on_screen {
            spawn(async move {
                timer(HOLD_AFTER).await;
                let Some(mut current) = press.try_get().flatten().filter(|p| p.hold_round == Some(this)) else {
                    return;
                };
                current.engaged = true;
                let _ = press.try_set(Some(current));
                let _ = mark_at.try_set(at);
                let _ = mark_shown.try_set(true);
            });
        }
    };

    let moved = move |event: &ResponderEvent| {
        let Some(mut current) = press.get_untracked() else { return };
        let delta = event.gesture.delta;
        let to = Point { x: Points(current.at.x.0 + delta.x.0), y: Points(current.at.y.0 + delta.y.0) };
        if current.engaged {
            mark_at.set(to);
            if !current.dragged {
                let room = room.get_untracked();
                if let (Some(from), Some(to_share)) = (share(pictures, room, current.at), share(pictures, room, to))
                    && moved_far(from, to_share)
                {
                    current.dragged = true;
                    current.hold_elapsed_ms = Some((event.timestamp - current.began_ms).max(0.0));
                    press.set(Some(current));
                    origin_at.set(current.at);
                    origin_shown.set(true);
                }
            }
            return;
        }
        if current.hold_round.is_none() {
            return;
        }
        let room = room.get_untracked();
        if let (Some(from), Some(to_share)) = (share(pictures, room, current.at), share(pictures, room, to))
            && moved_far(from, to_share)
        {
            current.hold_round = None;
            press.set(Some(current));
        }
    };

    let lifted = move |event: &ResponderEvent| {
        mark_shown.set(false);
        origin_shown.set(false);
        let Some(current) = press.get_untracked() else { return };
        press.set(None);
        let delta = event.gesture.delta;
        let to = Point { x: Points(current.at.x.0 + delta.x.0), y: Points(current.at.y.0 + delta.y.0) };
        let room = room.get_untracked();
        if let (Some(from), Some(to)) = (share(pictures, room, current.at), share(pictures, room, to)) {
            let elapsed_ms = (event.timestamp - current.began_ms).max(0.0);
            let held =
                current.engaged || (current.hold_round.is_some() && elapsed_ms >= HOLD_AFTER.as_secs_f64() * 1000.0);
            if held && inside(from) {
                if moved_far(from, to) {
                    let hold_ms = clamp_ms(current.hold_elapsed_ms.unwrap_or(elapsed_ms));
                    on_drag(from, to, hold_ms);
                } else if !current.dragged {
                    on_hold(from, clamp_ms(elapsed_ms));
                }
            } else {
                on_touch(from, to);
            }
        }
    };

    let terminated = move |_: &ResponderEvent| {
        press.set(None);
        mark_shown.set(false);
        origin_shown.set(false);
    };

    view()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label("The simulator\u{2019}s screen")
        .on_layout(move |bounds: &Bounds<Points>| room.set(bounds.size))
        .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(granted)
        .on_responder_move(moved)
        .on_responder_release(lifted)
        .on_responder_terminate(terminated)
        .child(places(pictures))
        .child(origin_mark(origin_at, origin_shown))
        .child(hold_mark(mark_at, mark_shown))
}

/// Two places for pictures: the one shown, and the other, where the newest
/// picture loads out of sight until it takes over.
#[derive(Clone, Default, PartialEq)]
struct Pictures {
    sources: [SharedString; 2],
    sizes: [Option<Size<Points>>; 2],
    shown: usize,
    newest: usize,
}

impl Pictures {
    fn arrived(&mut self, source: SharedString) {
        if self.sources[self.shown] == source {
            self.newest = self.shown;
            return;
        }
        let hidden = 1 - self.shown;
        if self.sources[hidden] != source {
            self.sources[hidden] = source;
            self.sizes[hidden] = None;
        }
        self.newest = hidden;
        if self.sizes[hidden].is_some() {
            self.shown = hidden;
        }
    }

    fn loaded(&mut self, at: usize, size: Size<Points>) {
        self.sizes[at] = Some(size);
        if at == self.newest {
            self.shown = at;
        }
    }

    fn source(&self, at: usize) -> SharedString {
        self.sources[at].clone()
    }

    fn shows(&self, at: usize) -> bool {
        self.shown == at && self.sizes[at].is_some()
    }

    fn shown_size(&self) -> Option<Size<Points>> {
        self.sizes[self.shown]
    }
}

const SECRET: f32 = 360.0;

/// A line for words to type on another computer: masked for its lock-screen password, or plain
/// letters when typing into a window on it. Sent with Return or with the arrow at its end, which
/// `acts` names; when empty and `on_empty_return` is given, pressing Return sends a Return key.
#[allow(clippy::too_many_arguments)]
pub fn secret_field(
    name: &'static str,
    invites: impl IntoReactive<String>,
    acts: impl Fn() -> &'static str + 'static,
    masked: impl Fn() -> bool + Copy + 'static,
    auto_focus: bool,
    field_ref: Option<&ElementRef>,
    on_send: impl Fn(String) + Copy + 'static,
    on_empty_return: Option<impl Fn() + Copy + 'static>,
) -> View {
    let typed = signal(String::new());
    let send = move || {
        let text = typed.get_untracked();
        if !text.is_empty() {
            on_send(text);
            typed.set(String::new());
        } else if let Some(empty_return) = on_empty_return {
            empty_return();
        }
    };
    let field = input()
        .value(move || typed.get())
        .on_change(move |text: &str| typed.set(text.to_owned()))
        .on_submit(move |_: &str| send())
        .masked(masked)
        .auto_fill(move || if masked() { AutoFill::Password } else { AutoFill::Off })
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .auto_focus(auto_focus)
        .placeholder(invites)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(name)
        .flex_1()
        .min_w(px(0.0))
        .h(px(tokens::control()))
        .pl_4()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }));
    let field = match field_ref {
        Some(handle) => field.element_ref(handle),
        None => field,
    };
    let go = commit_icon_button(|| Icon::Onward, acts).disabled(move || typed.with(String::is_empty)).on_press(send);
    view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .max_w(px(SECRET))
        .pr_1()
        .rounded_full()
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .shadow_sm()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_within(|s| s.border_color(|| theme().ring))
        .child(field)
        .child(go)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(width: f32) -> Size<Points> {
        Size::new(Points(width), Points(100.0))
    }

    fn arrived(pictures: &mut Pictures, source: &str) -> usize {
        pictures.arrived(SharedString::from(source.to_owned()));
        (0..2).find(|&at| pictures.source(at) == source).expect("the picture has a place")
    }

    fn showing(pictures: &Pictures) -> Option<SharedString> {
        (0..2).find(|&at| pictures.shows(at)).map(|at| pictures.source(at))
    }

    #[test]
    fn a_picture_shows_once_it_has_loaded_and_the_one_before_stays_until_then() {
        let mut pictures = Pictures::default();
        let first = arrived(&mut pictures, "first");
        assert_eq!(showing(&pictures), None);
        pictures.loaded(first, size(160.0));
        assert_eq!(showing(&pictures).as_deref(), Some("first"));
        let second = arrived(&mut pictures, "second");
        assert_ne!(second, first);
        assert_eq!(showing(&pictures).as_deref(), Some("first"));
        assert_eq!(pictures.shown_size(), Some(size(160.0)));
        pictures.loaded(second, size(120.0));
        assert_eq!(showing(&pictures).as_deref(), Some("second"));
        assert_eq!(pictures.shown_size(), Some(size(120.0)));
    }

    #[test]
    fn a_newer_picture_takes_the_place_of_one_still_loading() {
        let mut pictures = Pictures::default();
        let first = arrived(&mut pictures, "first");
        pictures.loaded(first, size(160.0));
        let second = arrived(&mut pictures, "second");
        let third = arrived(&mut pictures, "third");
        assert_eq!(third, second);
        pictures.loaded(third, size(160.0));
        assert_eq!(showing(&pictures).as_deref(), Some("third"));
    }

    #[test]
    fn the_picture_shown_loading_again_does_not_bring_back_an_older_one() {
        let mut pictures = Pictures::default();
        let first = arrived(&mut pictures, "first");
        pictures.loaded(first, size(160.0));
        let second = arrived(&mut pictures, "second");
        pictures.loaded(second, size(160.0));
        pictures.loaded(first, size(160.0));
        assert_eq!(showing(&pictures).as_deref(), Some("second"));
    }

    #[test]
    fn a_picture_back_again_shows_at_once_where_it_had_loaded() {
        let mut pictures = Pictures::default();
        let first = arrived(&mut pictures, "first");
        pictures.loaded(first, size(160.0));
        let second = arrived(&mut pictures, "second");
        assert_eq!(arrived(&mut pictures, "first"), first);
        pictures.loaded(second, size(160.0));
        assert_eq!(showing(&pictures).as_deref(), Some("first"));
        arrived(&mut pictures, "second");
        assert_eq!(showing(&pictures).as_deref(), Some("second"));
    }

    #[test]
    fn hardware_keys_forward_letters_and_control_keys_but_not_local_shortcuts() {
        let mut a = KeyEvent::default();
        a.key = "a".into();
        assert_eq!(remote_key(&a), Some(RemoteKey::Text("a".into())));

        let mut upper = KeyEvent::default();
        upper.key = "A".into();
        upper.modifiers.shift = true;
        assert_eq!(remote_key(&upper), Some(RemoteKey::Text("A".into())));

        let mut space = KeyEvent::default();
        space.key = " ".into();
        assert_eq!(remote_key(&space), Some(RemoteKey::Text(" ".into())));

        let mut enter = KeyEvent::default();
        enter.key = "Enter".into();
        assert_eq!(remote_key(&enter), Some(RemoteKey::Key(Key::Return)));

        let mut back = KeyEvent::default();
        back.key = "Backspace".into();
        assert_eq!(remote_key(&back), Some(RemoteKey::Key(Key::Delete)));

        let mut cmd_w = KeyEvent::default();
        cmd_w.key = "w".into();
        cmd_w.modifiers.cmd = true;
        assert_eq!(remote_key(&cmd_w), None);

        let mut shift_only = KeyEvent::default();
        shift_only.key = "Shift".into();
        assert_eq!(remote_key(&shift_only), None);
    }

    #[test]
    fn screen_picture_forwards_direct_letter_and_control_key_presses() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn ScreenSurface() -> impl IntoElement {
            let events = signal(String::new());
            crate::app_window().id("screen").open(true).content(move || {
                let surface = screen_picture(
                    SharedString::default,
                    |_, _| {},
                    move |text| events.update(|log| log.push_str(&text)),
                    move |key| {
                        let tag = match key {
                            Key::Return => "[ret]",
                            Key::Delete => "[del]",
                            Key::Tab => "[tab]",
                            _ => "[key]",
                        };
                        events.update(|log| log.push_str(tag));
                    },
                    || true,
                )
                .test_id("remote-screen");
                view().size_full().child(surface).child(text(move || format!("typed:{}", events.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<ScreenSurface>());
        config.environment.os = Os::Linux;
        config.viewport = Size::new(Points(1024.0), Points(768.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:remote-screen").unwrap();
        app.press("id:remote-screen").unwrap();
        app.press_keys(&["p", "a", "s", "s", "backspace", "enter"]).unwrap();
        app.wait_for("text:typed:pass[del][ret]").unwrap();
    }

    #[test]
    fn device_picture_tells_taps_swipes_long_holds_and_hold_drags_apart() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::{Headless, TouchAction, TouchPointer};

        #[component]
        fn SimulatorSurface() -> impl IntoElement {
            let log = signal(String::new());
            let pictures = signal(Pictures::default());
            pictures.update(|p| {
                p.arrived("sim".into());
                p.loaded(0, Size::new(Points(400.0), Points(800.0)));
            });
            crate::app_window().id("sim").open(true).content(move || {
                let push = move |entry: &str| {
                    log.update(|s| {
                        if !s.is_empty() {
                            s.push(',');
                        }
                        s.push_str(entry);
                    });
                };
                let surface = device_picture_with(
                    pictures,
                    move |from, to| push(if moved_far(from, to) { "swipe" } else { "tap" }),
                    move |_, ms| {
                        assert!(ms >= 450, "hold reported {ms}ms");
                        push("hold");
                    },
                    move |from, to, hold_ms| {
                        assert!(moved_far(from, to), "drag must move past threshold");
                        assert!((450..1000).contains(&hold_ms), "drag hold reported {hold_ms}ms");
                        push("drag");
                    },
                )
                .test_id("device-screen");
                view().w(px(400.0)).h(px(800.0)).child(surface).child(text(move || format!("gestures:{}", log.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<SimulatorSurface>());
        config.environment.os = Os::Linux;
        config.viewport = Size::new(Points(400.0), Points(840.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:device-screen").unwrap();

        // 1. Short tap
        app.touch(&[TouchPointer::new(
            1,
            vec![
                TouchAction::Down {
                    target: "id:device-screen".into(),
                    position: Some(Point::new(px(200.0), px(400.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(80)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:gestures:tap").unwrap();

        // 2. Stationary long hold fires on release
        app.touch(&[TouchPointer::new(
            2,
            vec![
                TouchAction::Down {
                    target: "id:device-screen".into(),
                    position: Some(Point::new(px(200.0), px(400.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:gestures:tap,hold").unwrap();

        // 3. Long hold then drag sends drag with hold time measured before moving
        app.touch(&[TouchPointer::new(
            3,
            vec![
                TouchAction::Down {
                    target: "id:device-screen".into(),
                    position: Some(Point::new(px(100.0), px(200.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
                TouchAction::Move { position: Point::new(px(300.0), px(600.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(600)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:gestures:tap,hold,drag").unwrap();

        // 4. Long hold, drag away, then return to start cancels cleanly
        app.touch(&[TouchPointer::new(
            4,
            vec![
                TouchAction::Down {
                    target: "id:device-screen".into(),
                    position: Some(Point::new(px(100.0), px(200.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
                TouchAction::Move { position: Point::new(px(300.0), px(200.0)) },
                TouchAction::Move { position: Point::new(px(100.0), px(200.0)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:gestures:tap,hold,drag").unwrap();

        // 5. Moving past threshold before HOLD_AFTER cancels the hold and produces a swipe on release
        app.touch(&[TouchPointer::new(
            5,
            vec![
                TouchAction::Down {
                    target: "id:device-screen".into(),
                    position: Some(Point::new(px(200.0), px(500.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(100)) },
                TouchAction::Move { position: Point::new(px(200.0), px(300.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:gestures:tap,hold,drag,swipe").unwrap();
    }

    #[test]
    fn secret_field_does_not_reconfigure_input_on_unrelated_looking_updates_and_accepts_focus_in_ipad_sheet() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        use nsh_core::{
            MountBatch, MountItem,
            platform::{Idiom, Os},
        };
        use nsh_engine::{App, Engine, EngineConfig, MountSink, Root};
        use nsh_testing::Headless;

        struct InputConfigCounter(Arc<AtomicUsize>);
        impl MountSink for InputConfigCounter {
            fn submit(&self, batch: MountBatch) {
                let count = batch.items.iter().filter(|item| matches!(item, MountItem::Input { .. })).count();
                self.0.fetch_add(count, Ordering::SeqCst);
            }
        }

        // First: verify layout & pressability inside iPad PageSheet (`result_frame_with`).
        #[component]
        fn IpadSheetBench() -> impl IntoElement {
            let sent = signal(String::new());
            let frame = signal(0u32);
            let locked = move || {
                let _ = frame.get();
                true
            };
            let invites = move || if locked() { "Its password".to_owned() } else { "Type letters to send".to_owned() };
            let acts = move || if locked() { "Unlock" } else { "Type it" };
            let field = secret_field(
                "Type on the computer",
                invites,
                acts,
                locked,
                true,
                None,
                move |text| sent.set(text),
                None::<fn()>,
            )
            .test_id("password-pill");
            let controls = view().flex_row().items_center().justify_center().gap_2().w_full().child(field);
            let typed = view()
                .items_center()
                .gap_2()
                .pb_1()
                .child(controls)
                .child(text(move || format!("sent:{}", sent.get())));
            let body = view()
                .flex_1()
                .gap_3()
                .px_2p5()
                .py_2()
                .child(view().flex_1().min_h(px(0.0)).bg(|| theme().muted))
                .child(typed);
            crate::ui::result_frame_with(Icon::Screen, "Screen", "", None::<View>, || {}, view(), Vec::new(), body)
        }

        let mut config = EngineConfig::new(Root::of::<IpadSheetBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Pad;
        config.viewport = Size::new(Points(1180.0), Points(820.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:password-pill").unwrap();
        let pill = app.screen().layout("id:password-pill").unwrap().expect("pill layout");
        assert!(pill.bounds.size.width.0 > 200.0 && pill.bounds.size.height.0 >= 40.0, "pill={pill:?}");
        app.type_text("label:Type on the computer", "secret").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("text:sent:secret").unwrap();

        // Second: prove that updating a Looking-like signal while locked stays true
        // currently triggers redundant MountItem::Input reconfigurations every frame!
        #[component]
        fn LookingTickBench() -> impl IntoElement {
            let tick = signal(0u32);
            let locked = move || {
                let _ = tick.get();
                true
            };
            let invites = move || if locked() { "Its password".to_owned() } else { "Type letters to send".to_owned() };
            let acts = move || if locked() { "Unlock" } else { "Type it" };
            let field = secret_field("Type on the computer", invites, acts, locked, true, None, |_| {}, None::<fn()>);
            spawn(async move {
                for _ in 0..3 {
                    timer(Duration::from_millis(20)).await;
                    tick.update(|n| *n += 1);
                }
            });
            view().child(field)
        }

        let configs = Arc::new(AtomicUsize::new(0));
        let mut cfg = EngineConfig::new(App::Rust(Root::of::<LookingTickBench>()));
        cfg.environment.os = Os::Ios;
        cfg.viewport = Size::new(Points(1180.0), Points(820.0));
        let engine = Engine::start(cfg, || nsh_core::ApproxTextEngine, InputConfigCounter(configs.clone())).unwrap();
        let control = engine.control();
        let flush = || {
            let (tx, rx) = std::sync::mpsc::channel();
            control.flush(move |_| {
                let _ = tx.send(());
            });
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
        };
        flush();
        let initial = configs.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(120));
        flush();
        let after = configs.load(Ordering::SeqCst);
        assert_eq!(
            after,
            initial,
            "MountItem::Input fired {} extra times on unchanged locked frames!",
            after - initial
        );
    }
}
