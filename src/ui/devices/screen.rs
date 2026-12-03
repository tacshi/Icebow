use gannet_proto::Key;
use nsh_base::{input, theme};
use nsh_core::{AutoFill, KeyCapture, KeyEvent, ObjectPosition, element::ImageSrc, prelude::*};

use crate::ui::{button::commit_icon_button, icons::Icon, motion, tokens};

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

pub fn device_picture(
    source: impl Fn() -> SharedString + Copy + 'static,
    on_touch: impl Fn((f64, f64), (f64, f64)) + Copy + 'static,
) -> View {
    let room = signal(Size::<Points>::default());
    let pictures = pictures_of(source);
    let began = signal(None::<Point<Points>>);
    let lifted = move |event: &ResponderEvent| {
        let Some(from) = began.get_untracked() else { return };
        began.set(None);
        let moved = event.gesture.delta;
        let to = Point { x: Points(from.x.0 + moved.x.0), y: Points(from.y.0 + moved.y.0) };
        let room = room.get_untracked();
        if let (Some(from), Some(to)) = (share(pictures, room, from), share(pictures, room, to)) {
            on_touch(from, to);
        }
    };
    view()
        .flex_1()
        .min_h(px(0.0))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label("The simulator\u{2019}s screen")
        .on_layout(move |bounds: &Bounds<Points>| room.set(bounds.size))
        .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(move |event: &ResponderEvent| began.set(Some(event.location)))
        .on_responder_release(lifted)
        .on_responder_terminate(move |_: &ResponderEvent| began.set(None))
        .child(places(pictures))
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
/// It takes the keys as it shows.
pub fn secret_field(
    name: &'static str,
    invites: impl IntoReactive<String>,
    acts: impl Fn() -> &'static str + 'static,
    masked: impl Fn() -> bool + Copy + 'static,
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
        .auto_focus(true)
        .placeholder(invites)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(name)
        .flex_1()
        .min_w(px(0.0))
        .h(px(tokens::control()))
        .pl_4()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }));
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
                    || SharedString::default(),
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
}
