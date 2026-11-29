//! The Line: the one input, always present (DESIGN.md, "Structure"). A composer: what you say on
//! top, and under it where it runs, the terminal, and send, which stops a turn that is going
//! while nothing is typed.

mod agents;
mod along;
mod options;
mod picker;

pub use agents::{AgentPicker, Taker};
pub use along::{Along, COMMANDS_OFFERED, Offer, SESSIONS_OFFERED, along_row, attach_button, offer_list};
pub use options::{Choosable, options_menu};
pub use picker::{Adding, Folder, FolderBrowser, Listing, Place, WherePicker};

use std::path::PathBuf;

use nsh_base::{input, theme};
use nsh_core::{element::FileDropEvent, keymap::When, prelude::*};

use super::{
    button::{commit_icon_button, small_icon_button},
    icons::Icon,
    motion,
    text::{Type, keycap, label, quoted},
    tokens::{self, Corner},
};

/// One line of what is typed, as tall as the type sets it.
const LINE: f32 = 20.0;

/// What the Line needs from its screen.
pub struct Line<Predicts, Asks, Ready, Send> {
    /// What is typed. The screen owns it.
    pub draft: Signal<String>,
    /// Words a session showed that the next thing said is about, while there are any. The Line shows
    /// them over what is typed, with a way to drop them.
    pub quote: Signal<Option<String>>,
    /// What Tern predicts will be said next, while it predicts anything. The Line shows it as
    /// ghost text in the field: all of it while nothing is typed, the rest of it while what is
    /// typed begins it. Tab takes it (a button on a phone); nothing sends it.
    pub predicts: Predicts,
    /// What the empty Line invites: to say what you want, or to say more to the session that is open.
    pub asks: Asks,
    /// The field, for its screen to put the cursor in.
    pub field: ElementRef,
    /// Whether there is a host to hear it. While there is not, nothing is sent and what is
    /// typed stays.
    pub ready: Ready,
    /// The person sent what is typed.
    pub on_send: Send,
    /// The person asked to talk instead. Given one, a phone's button is for talking while
    /// nothing is typed.
    pub on_talk: Option<Box<dyn Fn()>>,
    /// A turn the Line can stop. Given one, while it is going and nothing is typed the button
    /// is for stopping it; typing makes it Send again, and what is sent waits for the turn.
    pub stop: Option<Stop>,
    /// What stands over what is typed: the things that go with it ([`along_row`]), and what
    /// an "@" offers ([`offer_list`]).
    pub over: Option<AnyElement>,
    /// Files were dropped on the Line: where each is on this device.
    pub on_drop: Option<Box<dyn Fn(Vec<PathBuf>)>>,
    /// Asked when Return is pressed: true if something else took it (what "@" offers), and
    /// nothing is sent.
    pub takes_return: Option<Box<dyn Fn() -> bool>>,
}

/// The turn of the session the Line speaks to, which the Line's button stops.
pub struct Stop {
    /// Whether a turn is going.
    pub going: Box<dyn Fn() -> bool>,
    /// The person asked for it to stop.
    pub on_stop: Box<dyn Fn()>,
}

/// Where a dropped file is, from the address the system gives for it.
fn dropped(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    // After the scheme may stand a host, which for a file here is none or this machine.
    let path = &path[path.find('/')?..];
    let (mut bytes, mut rest) = (Vec::with_capacity(path.len()), path.as_bytes());
    while let [first, more @ ..] = rest {
        let escaped = (*first == b'%').then(|| more.get(..2)).flatten();
        let byte = escaped.and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        match byte {
            Some(byte) => {
                bytes.push(byte);
                rest = &more[2..];
            }
            None => {
                bytes.push(*first);
                rest = more;
            }
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    // On Windows the path begins at its drive, after the address's own slash: /C:/Users/… is
    // C:\Users\….
    if cfg!(windows)
        && let Some(drive) = path.strip_prefix('/').filter(|rest| rest.as_bytes().get(1) == Some(&b':'))
    {
        return Some(PathBuf::from(drive.replace('/', "\\")));
    }
    Some(PathBuf::from(path))
}

impl<Predicts, Asks, Ready, Send> Line<Predicts, Asks, Ready, Send>
where
    Predicts: Fn() -> Option<SharedString> + Copy + 'static,
    Asks: Fn() -> &'static str + 'static,
    Ready: Fn() -> bool + Copy + 'static,
    Send: Fn(String) + Copy + 'static,
{
    /// The Line. Under what is typed sits a row: `scope` at its start (where the request will
    /// run) and `tools` before the send button (the terminal). With neither, the Line is one
    /// row: what is typed, and send beside it.
    pub fn build<S: IntoElement, T: IntoElement>(self, scope: Option<S>, tools: Option<T>) -> View {
        let Self {
            draft,
            quote,
            predicts,
            asks,
            field: handle,
            ready,
            on_send,
            on_talk,
            stop,
            over,
            on_drop,
            takes_return,
        } = self;
        let phone = tokens::compact();
        // With one line in it the field is as tall as the controls beside and under it, so the
        // line sits level with them.
        let least = tokens::control();
        let empty = move || draft.with(|text| text.trim().is_empty());
        let send = move || {
            let text = draft.get_untracked().trim().to_owned();
            if !text.is_empty() && ready() {
                draft.set(String::new());
                on_send(text);
            }
        };
        // The prediction still on offer: what is typed, and the rest of what is predicted after it.
        let ghost = move || {
            let whole = predicts()?;
            let typed = draft.get();
            let begins = whole.len() > typed.len()
                && whole.is_char_boundary(typed.len())
                && whole[..typed.len()].eq_ignore_ascii_case(&typed);
            begins.then(|| {
                (SharedString::from(typed.clone()), SharedString::from(whole[typed.len()..].to_owned()), whole)
            })
        };
        let take = move || {
            if let Some((_, _, whole)) = ghost() {
                draft.set(whole.to_string());
                handle.focus();
            }
        };
        let size = if phone { 16.0 } else { 15.0 };
        let field = input()
            .value(move || draft.get())
            .on_change(move |text: &str| draft.set(text.to_owned()))
            .on_submit(move |_: &str| {
                // What an "@" offers takes Return first: the first of them is pointed at.
                if !takes_return.as_ref().is_some_and(|takes| takes()) {
                    send();
                }
            })
            .element_ref(&handle)
            // While a prediction shows, it stands where the invitation would.
            .placeholder(move || if ghost().is_some() { String::new() } else { asks().to_owned() })
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .label("Say what you want")
            // A long request wraps and the Line grows with it, up to a point. Return sends and
            // the Line keeps the focus for the next one.
            .multiline(true)
            .submit_behavior(SubmitBehavior::Submit)
            .min_w(px(0.0))
            .min_h(px(least))
            .max_h(px(least + LINE * 4.0))
            .py(px((least - LINE) / 2.0))
            // What you type lines up with the label of the button under it.
            .px_3()
            // 16pt on a phone, so the system does not zoom the field.
            .text_size(px(size));
        // The ghost lies under the field's first line, set as the field sets its own text: what
        // is typed, unseen, and then the rest of the prediction where the typing would go on.
        let behind = when(
            move || ghost().is_some(),
            move || {
                let part = move |rest: bool| {
                    text(move || {
                        ghost().map(|(typed, rest_of, _)| if rest { rest_of } else { typed }).unwrap_or_default()
                    })
                    .text_size(px(size))
                    .number_of_lines(1_u32)
                };
                view()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top_0()
                    .h(px(least))
                    .px_3()
                    .flex_row()
                    .items_center()
                    .overflow_hidden()
                    .pointer_events(PointerEvents::None)
                    .child(part(false).flex_shrink_0().opacity(0.0))
                    .child(part(true).text_color(|| theme().muted_foreground))
            },
        );
        let field = view().relative().flex_1().min_w(px(0.0)).child(behind).child(field);
        // How it is taken: Tab on a computer, which the keycap says; a button under a thumb.
        let offer = when(
            move || ghost().is_some(),
            move || {
                if phone {
                    nsh_base::button()
                        .h(px(28.0))
                        .px_2p5()
                        .justify_center()
                        .rounded(|| tokens::corner(Corner::Small))
                        .bg(|| theme().muted)
                        .on_press(take)
                        .child(label("Use", Type::Step))
                        .into_element()
                } else {
                    // Bound only while a prediction shows: otherwise Tab moves the focus as usual.
                    on_key_with("tab", KeyOptions { when: When::Always, ..KeyOptions::default() }, move |_| take());
                    keycap("Tab").into_element()
                }
            },
        );
        let field = view().flex_row().items_center().gap_2().child(field).child(offer);
        // With nothing typed, the button stops a turn that is going; else, on a phone, it is for
        // talking, where talking is on offer. Once something is typed it sends.
        let (going, on_stop) = match stop {
            Some(Stop { going, on_stop }) => (Some(going), Some(on_stop)),
            None => (None, None),
        };
        let going = computed(move || going.as_ref().is_some_and(|going| going()));
        let stops = move || going.get() && empty();
        let can_talk = on_talk.is_some();
        let talks = move || !stops() && can_talk && phone && empty();
        let glyph = move || match (stops(), talks()) {
            (true, _) => Icon::Stop,
            (_, true) => Icon::Talk,
            _ => Icon::Send,
        };
        let name = move || match (stops(), talks()) {
            (true, _) => "Stop",
            (_, true) => "Talk",
            _ => "Send",
        };
        let commit = move || match (&on_stop, &on_talk) {
            (Some(stop), _) if stops() => stop(),
            (_, Some(talk)) if talks() => talk(),
            _ => send(),
        };
        let commit = commit_icon_button(glyph, name)
            .disabled(move || !ready() || (!stops() && !talks() && empty()))
            .on_press(commit);
        let line = view()
            // The inset equals the difference between the Line's corner and its controls'.
            .p_2p5()
            .rounded(|| tokens::corner(Corner::Largest))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_lg()
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .focus_within(|s| {
                s.border_color(|| theme().ring).outline(px(3.0)).outline_color(|| theme().ring.opacity(0.22))
            });
        // Files let go over the Line go with what is said next. While they are held over it
        // the Line says it will take them, as it says it has the focus.
        let held = signal(false);
        let line = match on_drop {
            Some(on_drop) => line
                .on_file_drag_enter(move |_: &nsh_core::element::FileDragEvent| held.set(true))
                .on_file_drag_leave(move || held.set(false))
                .on_file_drop(move |files: &FileDropEvent| {
                    held.set(false);
                    on_drop(files.uris.iter().filter_map(|uri| dropped(uri)).collect());
                })
                .style_when(
                    move || held.get(),
                    |s| s.border_color(|| theme().ring).outline(px(3.0)).outline_color(|| theme().ring.opacity(0.22)),
                ),
            None => line,
        };
        let about = when(
            move || quote.with(Option::is_some),
            move || {
                view()
                    .flex_row()
                    .items_start()
                    .gap_1()
                    .pl_3()
                    .child(quoted(move || SharedString::from(quote.get().unwrap_or_default())).flex_1().min_w(px(0.0)))
                    .child(
                        small_icon_button(Icon::Close, || "Ask without this".into()).on_press(move || quote.set(None)),
                    )
            },
        );
        if scope.is_none() && tools.is_none() {
            // Send stays at the foot as what is typed grows.
            let row = view().flex_row().items_end().gap_1().child(field.flex_1().min_w(px(0.0))).child(commit);
            return line.gap_1p5().child(about).child(over).child(row);
        }
        // Under what you say: where it runs at one end, the terminal and send at the other.
        let controls =
            view().flex_row().items_center().gap_1().child(scope).child(view().flex_1()).child(tools).child(commit);
        line.gap_1p5().child(about).child(over).child(field).child(controls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_file_is_where_its_address_says_on_this_system() {
        assert_eq!(dropped("https://example.com/notes.txt"), None);
        if cfg!(windows) {
            let path = dropped("file:///C:/Users/ada/tide%20notes.txt");
            assert_eq!(path, Some(PathBuf::from(r"C:\Users\ada\tide notes.txt")));
        } else {
            assert_eq!(dropped("file:///Users/ada/tide%20notes.txt"), Some(PathBuf::from("/Users/ada/tide notes.txt")));
            assert_eq!(dropped("file://localhost/tmp/a.txt"), Some(PathBuf::from("/tmp/a.txt")));
        }
    }
}
