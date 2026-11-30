mod agent;
mod along;
mod picker;

pub use agent::{AgentMenu, Choosable, Taker};
pub use along::{Along, Choosing, Offer, Shown, along_row, attach_button, offer_list};
pub use picker::{Computer, Folder, FolderBrowser, Listing, Place, WherePicker};

use std::{path::PathBuf, rc::Rc};

use nsh_base::{input, theme};
use nsh_core::{element::FileDropEvent, keymap::When, prelude::*};

use super::{
    button::{commit_icon_button, small_icon_button},
    icons::Icon,
    motion,
    text::{Type, label, quoted},
    tokens::{self, Corner},
};

const LINE: f32 = 20.0;
const PASTED_MOST: u64 = 64 << 20;

pub struct Line<Predicts, Asks, Ready, Send> {
    pub draft: Signal<String>,
    pub quote: Signal<Option<String>>,
    pub predicts: Predicts,
    pub asks: Asks,
    pub field: ElementRef,
    pub ready: Ready,
    pub on_send: Send,
    pub on_talk: Option<Box<dyn Fn()>>,
    pub stop: Option<Stop>,
    pub over: Option<AnyElement>,
    pub on_files: Option<Box<dyn Fn(Given)>>,
    pub takes_return: Option<Box<dyn Fn() -> bool>>,
}

pub struct Stop {
    pub going: Box<dyn Fn() -> bool>,
    pub on_stop: Box<dyn Fn()>,
}

#[derive(Debug, Default)]
pub struct Given {
    pub found: Vec<PathBuf>,
    pub made: Vec<PastedFile>,
    pub too_large: Vec<PastedFile>,
}

impl Given {
    fn is_empty(&self) -> bool {
        self.found.is_empty() && self.made.is_empty() && self.too_large.is_empty()
    }
}

fn picture(file: &PastedFile) -> bool {
    file.mime.starts_with("image/")
}

fn an_address(text: &str) -> bool {
    let text = text.trim();
    let schemes = ["http://", "https://", "file:"];
    !text.contains(char::is_whitespace) && schemes.iter().any(|scheme| text.starts_with(scheme))
}

fn pasted(paste: &PasteEvent) -> (Option<String>, Given) {
    let found: Vec<PathBuf> = paste.uris.iter().filter_map(|uri| dropped(uri)).collect();
    let files = || paste.files.iter().chain(&paste.too_large);
    let real = !found.is_empty() || files().any(|file| !picture(file));
    let named = files().any(picture) && an_address(&paste.text);
    if !paste.text.trim().is_empty() && !real && !named {
        return (Some(paste.text.clone()), Given::default());
    }
    (None, Given { found, made: paste.files.clone(), too_large: paste.too_large.clone() })
}

fn dropped(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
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
    pub fn build<A: IntoElement, S: IntoElement, T: IntoElement>(
        self,
        adds: Option<A>,
        scope: Option<S>,
        tools: Option<T>,
    ) -> View {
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
            on_files,
            takes_return,
        } = self;
        let on_files: Option<Rc<dyn Fn(Given)>> = on_files.map(Rc::from);
        let fingers = tokens::fingers();
        let least = tokens::control();
        let empty = move || draft.with(|text| text.trim().is_empty());
        let send = move || {
            let text = draft.get_untracked().trim().to_owned();
            if !text.is_empty() && ready() {
                draft.set(String::new());
                on_send(text);
            }
        };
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
        let size = if fingers { 16.0 } else { 15.0 };
        let field = input()
            .value(move || draft.get())
            .on_change(move |text: &str| draft.set(text.to_owned()))
            .on_submit(move |_: &str| {
                if !takes_return.as_ref().is_some_and(|takes| takes()) {
                    send();
                }
            })
            .element_ref(&handle)
            .placeholder(move || if ghost().is_some() { String::new() } else { asks().to_owned() })
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .label("Say what you want")
            .multiline(true)
            .submit_behavior(SubmitBehavior::Submit)
            .min_w(px(0.0))
            .min_h(px(least))
            .max_h(px(least + LINE * 4.0))
            .py(px((least - LINE) / 2.0))
            .px_3()
            .text_size(px(size));
        let field = match on_files.clone() {
            Some(on_files) => field.paste_behavior(PasteBehavior::Report).paste_max_size(PASTED_MOST).on_paste(
                move |paste: &PasteEvent| {
                    let (words, given) = pasted(paste);
                    if let Some(words) = words {
                        handle.insert_text(words);
                    }
                    if !given.is_empty() {
                        on_files(given);
                    }
                },
            ),
            None => field,
        };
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
                    .child(part(true).flex_shrink(1.0).min_w(px(0.0)).text_color(|| theme().muted_foreground))
                    .child((!fingers).then(|| {
                        label("\u{21e5} Tab", Type::Micro)
                            .ml_2()
                            .flex_shrink_0()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(|| theme().muted_foreground.opacity(0.7))
                    }))
            },
        );
        let field = view().relative().flex_1().min_w(px(0.0)).child(behind).child(field);
        let offer = when(
            move || ghost().is_some(),
            move || {
                if fingers {
                    nsh_base::button()
                        .h(px(tokens::small()))
                        .px_2p5()
                        .justify_center()
                        .rounded(|| tokens::corner(Corner::Small))
                        .bg(|| theme().muted)
                        .on_press(take)
                        .child(label("Use", Type::Step))
                        .into_element()
                } else {
                    on_key_with("tab", KeyOptions { when: When::Always, ..KeyOptions::default() }, move |_| take());
                    view().into_element()
                }
            },
        );
        let field = view().flex_row().items_center().gap_2().child(field).child(offer);
        let (going, on_stop) = match stop {
            Some(Stop { going, on_stop }) => (Some(going), Some(on_stop)),
            None => (None, None),
        };
        let going = computed(move || going.as_ref().is_some_and(|going| going()));
        let stops = move || going.get() && empty();
        let can_talk = on_talk.is_some();
        let talks = move || !stops() && can_talk && fingers && empty();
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
            .p_2p5()
            .rounded(|| tokens::corner(Corner::Largest))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_lg()
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .focus_within(|s| s.border_color(|| theme().ring));
        let held = signal(false);
        let line = match on_files {
            Some(on_files) => line
                .on_file_drag_enter(move |_: &nsh_core::element::FileDragEvent| held.set(true))
                .on_file_drag_leave(move || held.set(false))
                .on_file_drop(move |files: &FileDropEvent| {
                    held.set(false);
                    let found = files.uris.iter().filter_map(|uri| dropped(uri)).collect();
                    on_files(Given { found, ..Given::default() });
                })
                .style_when(move || held.get(), |s| s.border_color(|| theme().ring).bg(|| theme().muted)),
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
        let controls =
            view().flex_row().items_center().gap_1().child(adds).child(view().flex_1()).child(tools).child(commit);
        let line = line.gap_1().child(about).child(over).child(field).child(controls);
        match scope {
            Some(scope) => {
                view().gap_1().child(line).child(view().flex_row().items_center().min_w(px(0.0)).px_1p5().child(scope))
            }
            None => line,
        }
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

    fn paste(text: &str, files: Vec<PastedFile>, uris: Vec<String>) -> PasteEvent {
        let mut paste = PasteEvent::new(text);
        paste.files = files;
        paste.uris = uris;
        paste
    }

    #[test]
    fn a_paste_brings_its_words_or_its_files_and_not_a_picture_of_its_words() {
        let shot = || PastedFile::image(vec![0x89, b'P', b'N', b'G']);
        let (words, given) = pasted(&paste("High water at 04:12", Vec::new(), Vec::new()));
        assert_eq!(words.as_deref(), Some("High water at 04:12"));
        assert!(given.is_empty());
        let (words, given) = pasted(&paste("", vec![shot()], Vec::new()));
        assert_eq!(words, None);
        assert_eq!(given.made.len(), 1);
        let (words, given) = pasted(&paste("mon\t04:12", vec![shot()], Vec::new()));
        assert_eq!(words.as_deref(), Some("mon\t04:12"));
        assert!(given.is_empty());
        let (words, given) = pasted(&paste("https://example.com/chart.png", vec![shot()], Vec::new()));
        assert_eq!(words, None);
        assert_eq!(given.made.len(), 1);
        let uri = if cfg!(windows) { "file:///C:/tide%20notes.txt" } else { "file:///tmp/tide%20notes.txt" };
        let (words, given) = pasted(&paste("tide notes.txt", Vec::new(), vec![uri.to_owned()]));
        assert_eq!(words, None);
        assert_eq!(given.found, dropped(uri).into_iter().collect::<Vec<_>>());
        let document = PastedFile::new("tides.pdf", "application/pdf", b"%PDF".to_vec());
        let (words, given) = pasted(&paste("tides.pdf", vec![document], Vec::new()));
        assert_eq!(words, None);
        assert_eq!(given.made.len(), 1);
    }
}
