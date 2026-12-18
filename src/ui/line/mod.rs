mod agent;
mod along;
mod branch;
mod composer;
mod context;
mod file_browser;
mod mention;
mod menu;
mod phone_menu;
mod picker;
mod session_picker;
mod sidecar;
mod spell;

pub use agent::{AgentMenu, Choosable, Taker};
pub use along::{
    Adding, Along, Choosing, Offer, Shown, add_menu, along_row, file_size, offer_list, this_device_label, went_along,
};
pub use branch::{BranchChoice, BranchMenu};
pub use composer::{Asked, LineField};
pub use context::{ContextMeter, ContextNudgeBar, ContextSnapshot, context_nudge_reason};
pub use file_browser::{PickedRemoteFile, RemoteFilePicker};
pub(crate) use mention::ChipSurface;
pub use mention::{Fill, Mentions, Named, Naming, file_chip, session_chip, source_chip};
pub use phone_menu::PhoneComposerMenu;
pub use picker::{AUTO_MACHINE_KEY, Computer, MachinePicker, Place, WherePicker, just_chat_row};
pub use session_picker::{SessionContextPicker, SessionPlace};
pub use sidecar::{SidecarOptionChoice, SidecarRouteBar};

use std::{path::PathBuf, rc::Rc};

use icebow_proto::Quote;
use nsh_base::theme;
use nsh_core::{element::FileDropEvent, keymap::When, prelude::*};

use self::composer::Composer;
use super::{
    button::{
        NavFocusable, capsule_action_size, capsule_commit_icon_button, capsule_height, capsule_inset,
        capsule_secondary_commit_icon_button, commit_icon_button, secondary_commit_icon_button, small_icon_button,
        small_icon_button_sized,
    },
    icons::{Icon, icon},
    motion,
    text::{STRONG, Type, label},
    tokens::{self, Corner, Ink},
};

const LINE: f32 = 20.0;
const PASTED_MOST: u64 = 64 << 20;

pub struct Line<Predicts, Asks, Ready, Send> {
    pub draft: Signal<String>,
    pub quotes: Signal<Vec<Quote>>,
    pub predicts: Predicts,
    pub asks: Asks,
    pub field: LineField,
    pub ready: Ready,
    pub on_send: Send,
    pub on_talk: Option<Box<dyn Fn()>>,
    pub talking: Option<Signal<bool>>,
    pub voice_level: Option<Signal<f32>>,
    pub stop: Option<Stop>,
    pub over: Option<AnyElement>,
    /// Whether non-text payload (attached files, goal lead start, etc.) allows sending with an empty draft.
    pub has_files: Option<Box<dyn Fn() -> bool>>,
    pub on_files: Option<Box<dyn Fn(Given)>>,
    pub on_choose_files: Option<Box<dyn Fn()>>,
    pub takes_return: Option<Box<dyn Fn() -> bool>>,
    /// What its words can name: the sessions and files they name show as chips.
    pub naming: Option<Naming>,
    /// Where a picture quoted in `quotes` loads from, when its address points beside the session.
    pub picture_at: Option<PictureAt>,
    /// Whether live spelling and grammar checking is enabled (default `true` when omitted).
    pub spell_check: Option<Rc<dyn Fn() -> bool>>,
}

pub type PictureAt = Rc<dyn Fn(&str) -> Option<SharedString>>;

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

/// The words and pictures quoted to go with the next message, each with what the person said
/// about it, and a button that leaves it out. A picture goes with a small thumbnail when it loads.
pub fn quotes_going(quotes: Signal<Vec<Quote>>) -> impl IntoElement {
    quotes_going_with(quotes, None, false)
}

fn quotes_going_with(quotes: Signal<Vec<Quote>>, picture_at: Option<PictureAt>, capsule: bool) -> impl IntoElement {
    let one = move |quote: ReadSignal<Quote>, _| {
        let gone = quote.with_untracked(|quote| quote.words.clone());
        let picture = quote.with_untracked(|quote| {
            quote.quoted_picture().map(|(name, address)| (name.to_owned(), address.to_owned()))
        });
        let has_picture = picture.is_some();
        let role = quote
            .with_untracked(|quote| quote.quoted_sidecar().map(|(handle, body)| (handle.to_owned(), body.to_owned())));
        let flat = |words: &str| words.split_whitespace().collect::<Vec<_>>().join(" ");
        let what = match (&picture, &role) {
            (Some((name, _)), _) if name.is_empty() => "a picture".to_owned(),
            (Some((name, _)), _) => format!("the picture {name}"),
            (None, Some((handle, body))) => format!("@{handle}: {}", flat(body)),
            (None, None) => quote.with_untracked(|quote| quote.words.clone()),
        };
        let said = move || match quote.with(|quote| {
            if let Some((name, _)) = quote.quoted_picture() {
                (Some(name.to_owned()), None)
            } else if let Some((_, body)) = quote.quoted_sidecar() {
                (None, Some(flat(body)))
            } else {
                (None, None)
            }
        }) {
            (Some(name), _) if name.is_empty() => SharedString::from("Picture"),
            (Some(name), _) => SharedString::from(name),
            (None, Some(body)) => SharedString::from(body),
            (None, None) => SharedString::from(format!("\u{201c}{}\u{201d}", quote.with(|quote| flat(&quote.words)))),
        };
        let role_tag = role.as_ref().map(|(handle, _)| SharedString::from(handle.to_owned()));
        let reply = move || SharedString::from(quote.with(|quote| flat(&quote.reply)));
        let replied = move || quote.with(|quote| !quote.reply.trim().is_empty());
        let name = move || {
            quote.with(|quote| match quote.reply.trim() {
                "" => SharedString::from(format!("Quoted: {what}")),
                reply => SharedString::from(format!("Quoted: {what}, with your reply: {reply}")),
            })
        };
        let failed = signal(false);
        let mark = match (&picture, &role) {
            (Some((_, address)), _) => {
                let address = address.clone();
                let picture_at = picture_at.clone();
                let side = if tokens::fingers() { 24.0 } else { 20.0 };
                dynamic(move || {
                    let src = (!failed.get()).then(|| picture_at.as_ref().and_then(|at| at(&address))).flatten();
                    match src {
                        Some(src) => view()
                            .size(px(side))
                            .flex_shrink_0()
                            .when(capsule, |v| v.rounded_full())
                            .when(!capsule, |v| v.rounded(|| tokens::corner(Corner::Small)))
                            .overflow_hidden()
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().card)
                            .child(
                                image(src)
                                    .size_full()
                                    .object_fit(nsh_core::ResizeMode::Cover)
                                    .fade_duration(motion::INSTANT)
                                    .on_error(move |_: &str| failed.set(true)),
                            )
                            .into_element(),
                        None => view()
                            .flex_shrink_0()
                            .text_color(|| theme().muted_foreground)
                            .child(icon(Icon::Photo, 13.0))
                            .into_element(),
                    }
                })
                .into_element()
            }
            (None, Some(_)) => view()
                .flex_shrink_0()
                .text_color(|| theme().muted_foreground)
                .child(icon(Icon::At, 13.0))
                .into_element(),
            (None, None) => view()
                .flex_shrink_0()
                .text_color(|| theme().muted_foreground)
                .child(icon(Icon::Quote, 13.0))
                .into_element(),
        };
        let capsule_h = capsule_action_size();
        let row = view()
            .flex_row()
            .items_center()
            .gap_2()
            .when(capsule, |v| {
                let lead_pad = if has_picture { ((capsule_h - 24.0) / 2.0).max(6.0) } else { 12.0 };
                v.h(px(capsule_h)).pl(px(lead_pad)).pr_0().rounded_full()
            })
            .when(!capsule, |v| v.pl_2p5().pr_0().rounded(|| tokens::corner(Corner::Medium)))
            .bg(|| theme().muted)
            .accessible(true)
            .label(name)
            .child(mark)
            .child(role_tag.map(|tag| {
                label(tag, Type::Step)
                    .font_weight(STRONG)
                    .number_of_lines(1)
                    .flex_shrink_0()
                    .text_color(|| theme().foreground)
            }))
            .child(
                label(said, Type::Step)
                    .number_of_lines(1)
                    .flex_grow(move || if replied() { 0.0_f32 } else { 1.0 })
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(|| theme().muted_foreground),
            )
            .child(when(replied, move || {
                label(reply, Type::Step)
                    .number_of_lines(1)
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(|| theme().foreground)
            }))
            .child({
                let gone_nav = gone.clone();
                let close = if capsule {
                    small_icon_button_sized(Icon::Close, capsule_h, || "Ask without this".into()).rounded_full()
                } else {
                    small_icon_button(Icon::Close, || "Ask without this".into())
                        .rounded(|| tokens::corner(Corner::Medium))
                };
                close
                    .on_press(move || quotes.update(|quotes| quotes.retain(|kept| kept.words != gone)))
                    .nav_focus_in_scope(1, 60, false, move || {
                        quotes.update(|quotes| quotes.retain(|kept| kept.words != gone_nav));
                        true
                    })
            });
        row
    };
    when(
        move || quotes.with(|quotes| !quotes.is_empty()),
        move || view().gap_1().child(each(move || quotes.get(), |quote: &Quote| quote.words.clone(), one.clone())),
    )
}

impl<Predicts, Asks, Ready, Send> Line<Predicts, Asks, Ready, Send>
where
    Predicts: Fn() -> Option<SharedString> + Copy + 'static,
    Asks: Fn() -> &'static str + 'static,
    Ready: Fn() -> bool + Copy + 'static,
    Send: Fn(String) + Copy + 'static,
{
    /// The Line, its controls led by `adds` and then `agent`, and `scope` under it.
    pub fn build<A: IntoElement, G: IntoElement, S: IntoElement>(
        self,
        adds: Option<A>,
        agent: Option<G>,
        scope: Option<S>,
    ) -> View {
        self.build_inner(adds, agent, scope, false)
    }

    /// Compact phone capsule Line: a single-row pill matching the bottom tools [`super::capsule`]
    /// height beside an external circular `+` button (`plus`), with any active `top_scope` (such
    /// as new-session folder/branch chips) tucked above the capsule and zero extra chrome
    /// underneath.
    pub fn build_capsule<P: IntoElement, S: IntoElement>(self, plus: Option<P>, top_scope: Option<S>) -> View {
        self.build_inner(plus, None::<View>, top_scope, true)
    }

    fn build_inner<A: IntoElement, G: IntoElement, S: IntoElement>(
        self,
        adds: Option<A>,
        agent: Option<G>,
        scope: Option<S>,
        capsule: bool,
    ) -> View {
        let Self {
            draft,
            quotes,
            predicts,
            asks,
            field: handle,
            ready,
            on_send,
            on_talk,
            talking,
            voice_level,
            stop,
            over,
            has_files,
            on_files,
            on_choose_files,
            takes_return,
            naming,
            picture_at,
            spell_check,
        } = self;
        if let Some(naming) = &naming {
            provide_context(naming.clone());
        }
        let on_files: Option<Rc<dyn Fn(Given)>> = on_files.map(Rc::from);
        let fingers = tokens::fingers();
        let capsule_action = capsule_action_size();
        let least = if capsule { capsule_action } else { tokens::control() };
        let attached = computed(move || has_files.as_ref().is_some_and(|has| has()));
        let replied = move || quotes.with(|quotes| quotes.iter().any(|quote| !quote.reply.trim().is_empty()));
        let has_role_quote = move || quotes.with(|quotes| quotes.iter().any(|quote| quote.quoted_sidecar().is_some()));
        // A memo: the buttons that follow it change only when the Line empties or fills, not
        // with every letter typed.
        let empty = computed(move || {
            draft.with(|text| text.trim().is_empty()) && !replied() && !has_role_quote() && !attached.get()
        });
        let empty = move || empty.get();
        let send = move || {
            handle.sync();
            let text = draft.get_untracked().trim().to_owned();
            if (!text.is_empty() || untracked(replied) || untracked(has_role_quote) || untracked(|| attached.get()))
                && ready()
            {
                batch(|| {
                    draft.set(String::new());
                    on_send(text);
                });
            }
        };
        let blank = signal(true);
        let ghost = move || predicts().filter(|_| blank.get());
        let has_prediction = signal(untracked(|| ghost().is_some()));
        effect(move || {
            let has = ghost().is_some();
            if has_prediction.get_untracked() != has {
                has_prediction.set(has);
            }
        });
        let take = move || {
            if let Some(whole) = ghost() {
                draft.set(whole.to_string());
                handle.focus();
            }
        };
        let accepted_prediction = signal(0_u64);
        effect(move || {
            if accepted_prediction.get() > 0 {
                untracked(take);
            }
        });
        let size = tokens::prose();
        let returned = signal(0_u64);
        let takes_return: Option<Rc<dyn Fn() -> bool>> = takes_return.map(Rc::from);
        let takes = takes_return.clone();
        effect(move || {
            if returned.get() > 0 {
                untracked(|| {
                    if !takes.as_ref().is_some_and(|takes| takes()) {
                        send();
                    }
                });
            }
        });
        // A software keyboard's return while offers show picks the chosen one; it never sends.
        effect(move || {
            if handle.soft_picked() > 0
                && let Some(takes) = takes_return.as_ref()
            {
                untracked(|| takes());
            }
        });
        let chose_files = signal(0_u64);
        effect(move || {
            if chose_files.get() > 0
                && let Some(choose) = on_choose_files.as_ref()
            {
                untracked(choose);
            }
        });
        let asks: Rc<dyn Fn() -> &'static str> = Rc::new(asks);
        let editor_asks = Rc::clone(&asks);
        let placeholder = move || {
            if capsule || ghost().is_some() { String::new() } else { editor_asks().to_owned() }
        };
        let field = Composer {
            draft,
            returned,
            chose_files,
            blank,
            handle,
            label: "Say what you want",
            on_files: on_files.clone(),
            naming,
            spell_check,
            has_prediction,
            accepted_prediction,
        }
        .build(placeholder, size, LINE, least, capsule);
        let capsule_placeholder = capsule.then(|| {
            let asks = Rc::clone(&asks);
            when(
                move || blank.get() && ghost().is_none(),
                move || {
                    let asks = Rc::clone(&asks);
                    view()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top_0()
                        .h(px(least))
                        .pl_1p5()
                        .pr_1()
                        .flex_row()
                        .items_center()
                        .overflow_hidden()
                        .pointer_events(PointerEvents::None)
                        .child(
                            text(move || SharedString::from(asks()))
                                .text_size(px(size))
                                .number_of_lines(1_u32)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .pointer_events(PointerEvents::None)
                                .text_color(|| theme().muted_foreground),
                        )
                },
            )
        });
        let ghost_overlay = when(
            move || ghost().is_some(),
            move || {
                let scale = motion::press_scale(true);
                view()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top_0()
                    .h(px(least))
                    .when(capsule, |v| v.pl_1p5().pr_1())
                    .when(!capsule, |v| v.px_3())
                    .flex_row()
                    .items_center()
                    .overflow_hidden()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(
                        text(move || ghost().unwrap_or_default())
                            .text_size(px(size))
                            .number_of_lines(1_u32)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .pointer_events(PointerEvents::None)
                            .text_color(|| theme().muted_foreground),
                    )
                    .child((!fingers).then(|| {
                        let kb = crate::keybindings::current_keybindings();
                        let badge = move || {
                            kb.and_then(|kb| {
                                let info =
                                    kb.primary_badge_info(crate::keybindings::ActionId::ComposerAcceptPrediction)?;
                                if info.plugin_icon.is_some() && kb.nav().mode() != crate::keybindings::NavMode::Session
                                {
                                    return None;
                                }
                                Some(info)
                            })
                        };
                        let plugin_icon = move || badge().and_then(|b| b.plugin_icon);
                        let is_pad = move || badge().is_some_and(|b| b.is_gamepad);
                        let hint_text =
                            move || badge().map(|b| b.label).unwrap_or_else(|| SharedString::from("\u{21e5} Tab"));
                        let btn = nsh_base::button()
                            .h(px(22.0))
                            .px_1p5()
                            .flex_row()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .gap_0p5()
                            .rounded(|| tokens::corner(Corner::Small))
                            .pointer_events(PointerEvents::Auto)
                            .text_color(|| theme().muted_foreground.opacity(0.7))
                            .transition_all()
                            .duration(motion::INSTANT)
                            .ease_out()
                            .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                            .active(move |s| s.bg(|| theme().border).text_color(|| theme().foreground).scale(scale))
                            .focus_visible(|s| {
                                s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0))
                            })
                            .accessibility_label(|| Some(SharedString::from("Use suggestion")))
                            .on_press(take)
                            .nav_focus_scoped(crate::keybindings::NavZone::Session, 1, 800, false, move || {
                                take();
                                true
                            })
                            .child(dynamic(move || plugin_icon().map(|ic| icon(ic, 10.0))))
                            .child(when(is_pad, || icon(Icon::Gamepad, 10.0)))
                            .child(label(hint_text, Type::Micro).font_weight(FontWeight::MEDIUM));
                        view().ml(px(2.0)).flex_shrink_0().pointer_events(PointerEvents::Auto).child(
                            crate::ui::button::bindable(crate::keybindings::ActionId::ComposerAcceptPrediction, btn),
                        )
                    }))
            },
        );
        let field =
            view().relative().flex_1().min_w(px(0.0)).child(field).child(capsule_placeholder).child(ghost_overlay);
        let offer = when(
            move || ghost().is_some(),
            move || {
                let takes = KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() };
                handle.bind_while_focused(move || on_key_with("tab", takes, move |_| take()));
                if fingers {
                    // A whole finger's target, drawn as a small outlined pill beside the
                    // suggestion, the way the desktop shows its Tab hint: a filled block
                    // the field's height read as a second field.
                    let pill = view()
                        .h(px(26.0))
                        .px_2p5()
                        .flex_row()
                        .items_center()
                        .rounded_full()
                        .border_1()
                        .border_color(|| theme().border)
                        .child(
                            label("Use", Type::Meta)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(|| theme().muted_foreground),
                        );
                    let btn_h = if capsule { capsule_action } else { tokens::small() };
                    let reach_y = ((tokens::touch_target() - btn_h) / 2.0).max(0.0);
                    nsh_base::button()
                        .h(px(btn_h))
                        .hit_slop(EdgeInsets { top: px(reach_y), bottom: px(reach_y), ..Default::default() })
                        .pl_1()
                        .justify_center()
                        .rounded_full()
                        .active(|s| s.opacity(0.6))
                        .on_press(take)
                        .child(pill)
                        .into_element()
                } else {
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
        let listening = move || talking.is_some_and(|sig| sig.get());
        let stops = move || !listening() && going.get() && empty();
        let line_owner = Owner::current();
        let on_talk: Option<Rc<dyn Fn()>> = on_talk.map(|talk| {
            let talk: Rc<dyn Fn()> = Rc::from(talk);
            Rc::new(move || line_owner.run(|| talk())) as Rc<dyn Fn()>
        });
        let can_talk = on_talk.is_some();
        let talks = move || !listening() && !stops() && can_talk && fingers && empty();
        let show_commit = move || !listening() || !empty();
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
        let talk_commit = on_talk.clone();
        let on_stop: Option<Rc<dyn Fn()>> = on_stop.map(Rc::from);
        let commit = when(show_commit, move || {
            let on_stop = on_stop.clone();
            let talk_commit = talk_commit.clone();
            let do_commit = Rc::new(move || match (&on_stop, &talk_commit) {
                (Some(stop), _) if stops() => stop(),
                (_, Some(talk)) if talks() => talk(),
                _ => send(),
            });
            let do_commit_press = Rc::clone(&do_commit);
            let do_commit_remote = Rc::clone(&do_commit);
            let is_disabled = move || !ready() || (!stops() && !talks() && empty());
            let btn = if capsule { capsule_commit_icon_button(glyph, name) } else { commit_icon_button(glyph, name) }
                .disabled(is_disabled)
                .on_press(move || do_commit_press())
                .nav_focus_ring_scoped_when(
                    crate::keybindings::NavZone::Session,
                    1,
                    900,
                    false,
                    move || !is_disabled(),
                    move || {
                        do_commit_remote();
                        true
                    },
                );
            let target_action = if untracked(stops) {
                crate::keybindings::ActionId::ComposerStop
            } else {
                crate::keybindings::ActionId::ComposerSend
            };
            crate::ui::button::bindable(target_action, btn)
        });
        let talk_pill = on_talk.clone();
        let listening_pill = when(listening, move || {
            let talk_pill = talk_pill.clone();
            let bars: [(f32, f32); 5] = [(4.0, 0.38), (7.0, 0.78), (5.0, 0.56), (8.0, 1.0), (4.5, 0.48)];
            let mut waveform =
                view().flex_row().items_center().gap(px(2.5)).h(px(18.0)).accessibility_elements_hidden(true);
            for (idle, weight) in bars {
                waveform = waveform.child(
                    view()
                        .w(px(3.0))
                        .h(move || {
                            let level = voice_level.map_or(0.0, |sig| sig.get()).clamp(0.0, 1.0);
                            let h = if reduce_motion() {
                                idle
                            } else {
                                (idle + level * (18.0 - idle) * weight).clamp(4.0, 18.0)
                            };
                            px(h)
                        })
                        .rounded_full()
                        .bg(|| theme().destructive)
                        .transition_all()
                        .duration(motion::INSTANT)
                        .ease_out(),
                );
            }
            let pill_height = if capsule { capsule_action } else { 34.0_f32 };
            let scale = motion::press_scale(false);
            let talk_pill_remote = talk_pill.clone();
            let pill = nsh_base::button()
                .h(px(pill_height))
                .px_3()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .rounded_full()
                .border_1()
                .border_color(|| theme().destructive.opacity(0.32))
                .bg(|| theme().destructive.opacity(0.14))
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().destructive.opacity(0.20)))
                .active(move |s| s.bg(|| theme().destructive.opacity(0.26)).scale(scale))
                .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(2.0)))
                .accessibility_label(|| Some(SharedString::from("Stop listening")))
                .on_press(move || {
                    if let Some(talk) = talk_pill.as_ref() {
                        talk();
                    }
                })
                .nav_focus_scoped(crate::keybindings::NavZone::Session, 1, 850, false, move || {
                    if let Some(talk) = talk_pill_remote.as_ref() {
                        talk();
                    }
                    true
                })
                .child(waveform)
                .child(label("Done", Type::Meta).font_weight(FontWeight::SEMIBOLD).text_color(|| theme().destructive));
            if is_desktop() {
                pill
            } else {
                let reach = ((tokens::touch_target() - pill_height) / 2.0).max(0.0);
                pill.hit_slop(EdgeInsets { top: px(reach), right: px(4.0), bottom: px(reach), left: px(4.0) })
            }
        });
        let talk_extra = on_talk.map(|talk| {
            when(
                move || can_talk && fingers && !listening() && !talks(),
                move || {
                    let talk = talk.clone();
                    if capsule {
                        capsule_secondary_commit_icon_button(Icon::Talk, || "Talk".into()).on_press(move || talk())
                    } else {
                        secondary_commit_icon_button(Icon::Talk, || "Talk".into()).on_press(move || talk())
                    }
                },
            )
        });
        let capsule_pad = capsule_inset();
        let capsule_radius = capsule_height() / 2.0;
        let line = view()
            .when(capsule, |v| v.flex_1().min_w(px(0.0)).p(px(capsule_pad)).rounded(px(capsule_radius)))
            .when(!capsule, |v| v.p_2p5().rounded(|| tokens::corner(Corner::Largest)))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .focus_within(|s| {
                s.border_color(|| theme().ring).outline(px(2.0)).outline_color(|| theme().ring.opacity(0.14))
            })
            .style_when(listening, |s| s.border_color(|| theme().destructive.opacity(0.45)));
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
                .style_when(move || held.get(), |s| s.border_color(|| theme().ring).bg(|| tokens::ink(Ink::Selection))),
            None => line,
        };
        let about = quotes_going_with(quotes, picture_at, capsule);
        super::layout::register_line_composer();
        if capsule {
            if let Some(sig) = super::layout::line_scope_height_signal() {
                let _ = sig.try_set(0.0);
            }
            let actions = view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_1p5()
                .child(listening_pill)
                .child(talk_extra)
                .child(commit);
            let inner_row = view().flex_row().items_end().gap_0p5().child(field.flex_1().min_w(px(0.0))).child(actions);
            let pill = line.test_id("phone-composer-capsule").gap(px(capsule_pad)).child(about).child(inner_row);
            let plus = adds.map(|plus| view().flex_shrink_0().child(plus));
            let row = view().flex_row().items_end().gap_2().child(plus).child(pill);
            let scope_row = scope.map(|scope| view().flex_row().items_center().min_w(px(0.0)).px_1().child(scope));
            return view().gap_1p5().child(over).child(scope_row).child(row);
        }
        // On a touch screen a press beside the buttons is still in the Line: it puts the keyboard
        // in the field rather than away, as a press anywhere else does.
        let between = view().flex_1().self_stretch().accessibility_elements_hidden(true);
        let between = match is_desktop() {
            true => between,
            false => between.on_press(move || handle.focus()),
        };
        let actions = view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .child(listening_pill)
            .child(talk_extra)
            .child(commit);
        let controls = view().flex_row().items_center().gap_1().child(adds).child(agent).child(between).child(actions);
        let line = line.gap_1().child(about).child(over).child(field).child(controls);
        match scope {
            Some(scope) => {
                let scope_height = super::layout::line_scope_height_signal();
                if let Some(sig) = scope_height {
                    cleanup(move || {
                        let _ = sig.try_set(0.0);
                    });
                }
                let row = view()
                    .flex_row()
                    .items_center()
                    .min_w(px(0.0))
                    .px_1p5()
                    .on_layout(move |bounds: &Bounds<Points>| {
                        if let Some(sig) = scope_height {
                            let h = bounds.size.height.0;
                            if (sig.get_untracked() - h).abs() > 0.5 {
                                sig.set(h);
                            }
                        }
                    })
                    .child(scope);
                view().gap_1().child(line).child(row)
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

    #[test]
    fn a_long_model_name_on_a_phone_shrinks_inside_the_line_without_pushing_send_out() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::ui::Pick;

        #[component]
        fn PhoneLine() -> impl IntoElement {
            let options = move || {
                vec![
                    Choosable {
                        key: "model".into(),
                        name: "Model".into(),
                        category: "model".into(),
                        says: "Gemini 4 Neon Ultra Long Preview Name".into(),
                        own: false,
                        default_value: "neon".into(),
                        choices: vec![Pick {
                            key: "neon".into(),
                            name: "Gemini 4 Neon Ultra Long Preview Name".into(),
                            about: "".into(),
                        }],
                        chosen: "neon".into(),
                    },
                    Choosable {
                        key: "reasoning".into(),
                        name: "Thinking".into(),
                        category: "thought_level".into(),
                        says: "High".into(),
                        own: false,
                        default_value: "high".into(),
                        choices: vec![Pick { key: "high".into(), name: "High".into(), about: "".into() }],
                        chosen: "high".into(),
                    },
                ]
            };
            let agent = AgentMenu {
                takers: Vec::new,
                on_take: |_: &SharedString| {},
                title: || "Agent".into(),
                options,
                on_open: || {},
                on_choose: |_: &SharedString, _: &SharedString| {},
                on_pick_model: |_: &SharedString, _: &SharedString, _: &SharedString| {},
                pinned: Vec::new,
                on_pin: |_: &SharedString, _: &SharedString| {},
            }
            .build(|| "Antigravity".into());
            let line = Line {
                draft: signal(String::new()),
                quotes: signal(Vec::new()),
                predicts: || None,
                asks: || "Say what you want\u{2026}",
                field: LineField::default(),
                ready: || true,
                on_send: |_| {},
                on_talk: None,
                talking: None,
                voice_level: None,
                stop: None,
                over: None,
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(Some(add_menu(|| vec![Adding::Photos, Adding::Files], |_| {})), Some(agent), None::<View>)
            .test_id("the-line");
            view().w_full().p_4().child(line)
        }

        for width in [390.0_f32, 320.0_f32] {
            let mut config = EngineConfig::new(Root::of::<PhoneLine>());
            config.environment.os = Os::Ios;
            config.viewport = Size::new(Points(width), Points(800.0));
            let mut app = Headless::start(config).unwrap();
            app.wait_for("id:the-line").unwrap();
            let line = app.screen().layout("id:the-line").unwrap().unwrap().bounds;
            let send = app.screen().layout("label:Send").unwrap().unwrap().bounds;
            assert!(
                send.origin.x.0 + send.size.width.0 <= line.origin.x.0 + line.size.width.0 + 0.5,
                "width={width}: send ({send:?}) overflowed line ({line:?})"
            );
        }
    }

    #[test]
    fn on_ipad_software_return_adds_a_new_line_and_magic_keyboard_enter_sends() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn IpadLine() -> impl IntoElement {
            let draft = signal(String::new());
            let sent = signal(String::new());
            let field = LineField::default();
            field.focus();
            let line = Line {
                draft,
                quotes: signal(Vec::new()),
                predicts: || Some(SharedString::from("Run the tests")),
                asks: || "Say what you want\u{2026}",
                field,
                ready: || true,
                on_send: move |words| sent.set(words),
                on_talk: None,
                talking: None,
                voice_level: None,
                stop: None,
                over: None,
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(None::<View>, None::<View>, None::<View>);
            view()
                .w_full()
                .p_4()
                .child(line)
                .child(text(move || format!("focused:{}", field.is_focused())))
                .child(text(move || format!("draft:{}", draft.get().replace('\n', "|"))))
                .child(text(move || format!("sent:{}", sent.get().replace('\n', "|"))))
        }

        let mut config = EngineConfig::new(Root::of::<IpadLine>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(1024.0), Points(768.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:line").unwrap();
        app.wait_for("text:focused:true").unwrap();

        // Tab on Magic Keyboard accepts the ghost suggestion on iPad.
        app.press_key("tab").unwrap();
        app.wait_for("text:draft:Run the tests").unwrap();
        app.wait_for("text:sent:").unwrap();

        // Software keyboard Return (entering "\n" through the sink) inserts a new line instead of sending.
        app.type_text("id:line", "\nnow").unwrap();
        app.wait_for("text:draft:Run the tests|now").unwrap();
        app.wait_for("text:sent:").unwrap();

        // Shift+Enter on Magic Keyboard also inserts a new line instead of sending.
        app.press_key("shift+enter").unwrap();
        app.press_keys(&["p", "l", "s"]).unwrap();
        app.wait_for("text:draft:Run the tests|now|pls").unwrap();
        app.wait_for("text:sent:").unwrap();

        // Plain Enter on Magic Keyboard sends the multiline draft.
        app.press_key("enter").unwrap();
        app.wait_for("text:sent:Run the tests|now|pls").unwrap();
    }

    #[test]
    fn on_ipad_software_return_picks_the_chosen_mention_instead_of_adding_a_line() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::ui::icons::Icon;

        #[component]
        fn IpadMentions() -> impl IntoElement {
            let draft = signal(String::new());
            let sent = signal(String::new());
            let field = LineField::default();
            field.focus();
            let asking = move || draft.with(|draft| draft.rsplit(' ').next().is_some_and(|word| word.starts_with('@')));
            let offers = move || {
                if asking() {
                    vec![Offer { key: "codex".into(), glyph: Icon::At, title: "@codex".into(), under: "Codex".into() }]
                } else {
                    Vec::new()
                }
            };
            let pick = move || {
                draft.update(|draft| {
                    let kept = draft.rsplit_once(' ').map_or("", |(kept, _)| kept).to_owned();
                    *draft = format!("{kept} @codex ").trim_start().to_owned();
                });
            };
            let over = offer_list(
                "Point at",
                offers,
                Choosing { at: || 0, by: |_: isize| {}, field },
                move |_: &SharedString| pick(),
            );
            let line = Line {
                draft,
                quotes: signal(Vec::new()),
                predicts: || None,
                asks: || "Say what you want\u{2026}",
                field,
                ready: || true,
                on_send: move |words| sent.set(words),
                on_talk: None,
                talking: None,
                voice_level: None,
                stop: None,
                over: Some(view().child(over).into_element()),
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: Some(Box::new(move || {
                    let asked = untracked(asking);
                    if asked {
                        pick();
                    }
                    asked
                })),
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(None::<View>, None::<View>, None::<View>);
            view()
                .w_full()
                .p_4()
                .child(line)
                .child(text(move || format!("focused:{}", field.is_focused())))
                .child(text(move || format!("draft:{}", draft.get().replace('\n', "|"))))
                .child(text(move || format!("sent:{}", sent.get().replace('\n', "|"))))
        }

        let mut config = EngineConfig::new(Root::of::<IpadMentions>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(1024.0), Points(768.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:line").unwrap();
        app.wait_for("text:focused:true").unwrap();

        app.type_text("id:line", "ask @co").unwrap();
        app.wait_for("text:@codex").unwrap();

        // Software keyboard Return (entering "\n" through the sink) picks the offer, adding no line.
        app.type_text("id:line", "\n").unwrap();
        app.wait_for("text:draft:ask @codex ").unwrap();
        app.wait_for("text:sent:").unwrap();

        // With no offers up, software Return goes back to adding a new line.
        app.type_text("id:line", "\nnow").unwrap();
        app.wait_for("text:draft:ask @codex |now").unwrap();
        app.wait_for("text:sent:").unwrap();
    }

    #[test]
    fn phone_line_toggles_voice_dictation_and_keeps_dictated_draft_for_send() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn VoiceLine() -> impl IntoElement {
            let draft = signal(String::new());
            let listening = signal(false);
            let voice_level = signal(0.6_f32);
            let sent = signal(String::new());
            let line = Line {
                draft,
                quotes: signal(Vec::new()),
                predicts: || None,
                asks: || "Say what you want\u{2026}",
                field: LineField::default(),
                ready: || true,
                on_send: move |words| sent.set(words),
                on_talk: Some(Box::new(move || {
                    if listening.get_untracked() {
                        listening.set(false);
                    } else {
                        listening.set(true);
                    }
                })),
                talking: Some(listening),
                voice_level: Some(voice_level),
                stop: None,
                over: None,
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(None::<View>, None::<View>, None::<View>);
            view()
                .w_full()
                .p_4()
                .child(line)
                .child(
                    nsh_base::button()
                        .accessibility_label(|| Some("Speak".into()))
                        .on_press(move || {
                            draft.set("run the tests".to_owned());
                        })
                        .child(text("Speak")),
                )
                .child(text(move || format!("sent:{}", sent.get())))
        }

        let mut config = EngineConfig::new(Root::of::<VoiceLine>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Talk").unwrap();

        // While listening with an empty draft, only the Done live pill is shown (no ambiguous Stop/Send).
        app.press("label:Talk").unwrap();
        app.wait_for("label:Stop listening").unwrap();
        app.wait_for("text:Done").unwrap();
        assert!(app.screen().layout("label:Send").unwrap().is_none());

        // Once words arrive, Send appears beside the live pill.
        app.press("label:Speak").unwrap();
        app.wait_for("label:Send").unwrap();
        app.wait_for("label:Stop listening").unwrap();

        // Pressing the live pill stops dictation and keeps the dictated draft.
        app.press("label:Stop listening").unwrap();
        app.wait_for("label:Send").unwrap();
        app.wait_for("label:Talk").unwrap();

        let talk = app.screen().layout("label:Talk").unwrap().unwrap().bounds;
        let send = app.screen().layout("label:Send").unwrap().unwrap().bounds;
        assert!((talk.size.width.0 - send.size.width.0).abs() < 0.5, "Talk ({talk:?}) and Send ({send:?}) share width");
        assert!(
            (talk.size.height.0 - send.size.height.0).abs() < 0.5,
            "Talk ({talk:?}) and Send ({send:?}) share height"
        );
        assert!(
            (talk.origin.y.0 - send.origin.y.0).abs() < 0.5,
            "Talk ({talk:?}) and Send ({send:?}) share vertical alignment"
        );
        let gap = send.origin.x.0 - (talk.origin.x.0 + talk.size.width.0);
        assert!((gap - 8.0).abs() < 0.5, "expected 8pt gap between Talk and Send, got {gap}");

        app.press("label:Send").unwrap();
        app.wait_for("text:sent:run the tests").unwrap();
    }

    #[test]
    fn phone_voice_task_spawned_from_talk_press_survives_talk_button_unmount() {
        use std::sync::{Mutex, OnceLock};

        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        static TX_SLOT: OnceLock<Mutex<Option<tokio::sync::mpsc::UnboundedSender<crate::voice::Event>>>> =
            OnceLock::new();
        let slot = TX_SLOT.get_or_init(|| Mutex::new(None));
        *slot.lock().unwrap() = None;

        #[component]
        fn AsyncVoiceLine() -> impl IntoElement {
            let draft = signal(String::new());
            let listening = signal(false);
            let voice_level = signal(0.0_f32);
            let line = Line {
                draft,
                quotes: signal(Vec::new()),
                predicts: || None,
                asks: || "Say what you want\u{2026}",
                field: LineField::default(),
                ready: || true,
                on_send: |_| {},
                on_talk: Some(Box::new(move || {
                    if listening.get_untracked() {
                        if let Some(tx) = TX_SLOT.get().and_then(|m| m.lock().unwrap().clone()) {
                            let _ = tx.send(crate::voice::Event::Final("hello from iphone".to_owned()));
                            let _ = tx.send(crate::voice::Event::Stopped);
                        }
                        return;
                    }
                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                    *TX_SLOT.get().unwrap().lock().unwrap() = Some(tx);
                    // Spawn without explicitly capturing an outer owner — Line must run `on_talk`
                    // under its own stable owner so unmounting the Talk button does not cancel it.
                    drop(spawn(async move {
                        while let Some(ev) = rx.recv().await {
                            match ev {
                                crate::voice::Event::Started => listening.set(true),
                                crate::voice::Event::Level(level) => voice_level.set(level),
                                crate::voice::Event::Partial(text) => draft.set(text),
                                crate::voice::Event::Final(text) => {
                                    draft.set(text);
                                    listening.set(false);
                                }
                                crate::voice::Event::Stopped => {
                                    listening.set(false);
                                    break;
                                }
                                crate::voice::Event::Error(_) => break,
                            }
                        }
                    }));
                })),
                talking: Some(listening),
                voice_level: Some(voice_level),
                stop: None,
                over: None,
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(None::<View>, None::<View>, None::<View>);
            view()
                .w_full()
                .p_4()
                .child(line)
                .child(text(move || format!("level:{:.1}", voice_level.get())))
                .child(text(move || format!("draft:{}", draft.get())))
        }

        let mut config = EngineConfig::new(Root::of::<AsyncVoiceLine>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Talk").unwrap();

        app.press("label:Talk").unwrap();
        let tx = loop {
            if let Some(tx) = slot.lock().unwrap().clone() {
                break tx;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };

        // Started unmounts the Talk button (`show_commit` flips false while draft is empty).
        tx.send(crate::voice::Event::Started).unwrap();
        app.wait_for("label:Stop listening").unwrap();

        // Subsequent Level and Partial events must still arrive on the spawned task!
        tx.send(crate::voice::Event::Level(0.8)).unwrap();
        app.wait_for("text:level:0.8").unwrap();
        tx.send(crate::voice::Event::Partial("hello".to_owned())).unwrap();
        app.wait_for("text:draft:hello").unwrap();

        // A single press on Done finishes cleanly and updates to the Final transcript.
        app.press("label:Stop listening").unwrap();
        app.wait_for("text:draft:hello from iphone").unwrap();
        app.wait_for("label:Talk").unwrap();
    }

    #[test]
    fn phone_talk_beside_stop_matches_stop_size_and_fits_narrow_width() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::ui::Pick;

        #[component]
        fn RunningPhoneLine() -> impl IntoElement {
            let options = move || {
                vec![Choosable {
                    key: "model".into(),
                    name: "Model".into(),
                    category: "model".into(),
                    says: "Gemini 4 Neon Ultra Long Preview Name".into(),
                    own: false,
                    default_value: "neon".into(),
                    choices: vec![Pick {
                        key: "neon".into(),
                        name: "Gemini 4 Neon Ultra Long Preview Name".into(),
                        about: "".into(),
                    }],
                    chosen: "neon".into(),
                }]
            };
            let agent = AgentMenu {
                takers: Vec::new,
                on_take: |_: &SharedString| {},
                title: || "Agent".into(),
                options,
                on_open: || {},
                on_choose: |_: &SharedString, _: &SharedString| {},
                on_pick_model: |_: &SharedString, _: &SharedString, _: &SharedString| {},
                pinned: Vec::new,
                on_pin: |_: &SharedString, _: &SharedString| {},
            }
            .build(|| "Antigravity".into());
            let line = Line {
                draft: signal(String::new()),
                quotes: signal(Vec::new()),
                predicts: || None,
                asks: || "Say what you want\u{2026}",
                field: LineField::default(),
                ready: || true,
                on_send: |_| {},
                on_talk: Some(Box::new(|| {})),
                talking: Some(signal(false)),
                voice_level: Some(signal(0.0_f32)),
                stop: Some(Stop { going: Box::new(|| true), on_stop: Box::new(|| {}) }),
                over: None,
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(Some(add_menu(|| vec![Adding::Photos, Adding::Files], |_| {})), Some(agent), None::<View>)
            .test_id("the-line");
            view().w_full().p_4().child(line)
        }

        for width in [390.0_f32, 320.0_f32] {
            let mut config = EngineConfig::new(Root::of::<RunningPhoneLine>());
            config.environment.os = Os::Ios;
            config.viewport = Size::new(Points(width), Points(800.0));
            let mut app = Headless::start(config).unwrap();
            app.wait_for("label:Talk").unwrap();
            app.wait_for("label:Stop").unwrap();
            let line = app.screen().layout("id:the-line").unwrap().unwrap().bounds;
            let talk = app.screen().layout("label:Talk").unwrap().unwrap().bounds;
            let stop = app.screen().layout("label:Stop").unwrap().unwrap().bounds;
            assert!(
                (talk.size.width.0 - 44.0).abs() < 0.5 && (talk.size.height.0 - 44.0).abs() < 0.5,
                "width={width}: Talk ({talk:?}) should be a 44x44pt touch target"
            );
            assert!(
                (talk.size.width.0 - stop.size.width.0).abs() < 0.5
                    && (talk.size.height.0 - stop.size.height.0).abs() < 0.5,
                "width={width}: Talk ({talk:?}) should match Stop ({stop:?})"
            );
            assert!(
                stop.origin.x.0 + stop.size.width.0 <= line.origin.x.0 + line.size.width.0 + 0.5,
                "width={width}: Stop ({stop:?}) overflowed line ({line:?})"
            );
        }
    }

    #[test]
    fn bare_files_enable_send_without_text() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn FileLine() -> impl IntoElement {
            let draft = signal(String::new());
            let has_files = signal(false);
            let sent = signal(0_u64);
            let field = LineField::default();
            field.focus();
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let line = Line {
                    draft,
                    quotes: signal(Vec::new()),
                    predicts: || None,
                    asks: || "Say what you want\u{2026}",
                    field,
                    ready: || true,
                    on_send: move |words: String| {
                        assert!(words.is_empty());
                        sent.update(|count| *count += 1);
                    },
                    on_talk: None,
                    talking: None,
                    voice_level: None,
                    stop: None,
                    over: None,
                    has_files: Some(Box::new(move || has_files.get())),
                    on_files: None,
                    on_choose_files: None,
                    takes_return: None,
                    naming: None,
                    picture_at: None,
                    spell_check: None,
                }
                .build(None::<View>, None::<View>, None::<View>);
                view()
                    .w_full()
                    .p_4()
                    .child(line)
                    .child(
                        nsh_base::button()
                            .accessibility_label(|| Some("Attach".into()))
                            .on_press(move || has_files.set(true))
                            .child(text("Attach")),
                    )
                    .child(text(move || format!("sent:{}", sent.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<FileLine>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(800.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:line").unwrap();

        // Without files or text, Send is disabled and pressing Enter does nothing.
        assert!(app.press("label:Send").is_err(), "Send is disabled without text or files");
        app.press_key("enter").unwrap();
        app.wait_for("text:sent:0").unwrap();

        // Once a file is attached, pressing Send sends with empty text.
        app.press("label:Attach").unwrap();
        app.press("label:Send").unwrap();
        app.wait_for("text:sent:1").unwrap();

        // Pressing Enter in the focused field also sends bare files.
        app.press_key("enter").unwrap();
        app.wait_for("text:sent:2").unwrap();
    }

    #[test]
    fn desktop_clicking_tab_hint_and_double_clicking_blank_composer_accept_prediction() {
        use std::time::Duration;

        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn DesktopPredictionLine() -> impl IntoElement {
            let draft = signal(String::new());
            let sent = signal(String::new());
            let field = LineField::default();
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let line = Line {
                    draft,
                    quotes: signal(Vec::new()),
                    predicts: || Some(SharedString::from("Looks good, run the full test suite and commit.")),
                    asks: || "Say what you want\u{2026}",
                    field,
                    ready: || true,
                    on_send: move |words| sent.set(words),
                    on_talk: None,
                    talking: None,
                    voice_level: None,
                    stop: None,
                    over: None,
                    has_files: None,
                    on_files: None,
                    on_choose_files: None,
                    takes_return: None,
                    naming: None,
                    picture_at: None,
                    spell_check: None,
                }
                .build(None::<View>, None::<View>, None::<View>)
                .test_id("the-line");
                view()
                    .w_full()
                    .p_4()
                    .child(line)
                    .child(
                        nsh_base::button()
                            .accessibility_label(|| Some("Clear draft".into()))
                            .on_press(move || draft.set(String::new()))
                            .child(text("Clear draft")),
                    )
                    .child(text(move || format!("focused:{}", field.is_focused())))
                    .child(text(move || format!("draft:{}", draft.get())))
                    .child(text(move || format!("sent:{}", sent.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<DesktopPredictionLine>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(800.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Use suggestion").unwrap();
        app.wait_for("text:\u{21e5} Tab").unwrap();

        // The desktop Tab hint sits inline to the right of the ghost text inside the Line.
        let line_bounds = app.screen().layout("id:the-line").unwrap().unwrap().bounds;
        let ghost_bounds =
            app.screen().layout("text:Looks good, run the full test suite and commit.").unwrap().unwrap().bounds;
        let hint_bounds = app.screen().layout("label:Use suggestion").unwrap().unwrap().bounds;
        assert!(
            hint_bounds.origin.x.0 >= ghost_bounds.origin.x.0 + ghost_bounds.size.width.0 - 0.5,
            "Tab hint ({hint_bounds:?}) should sit to the right of ghost text ({ghost_bounds:?})"
        );
        assert!(
            hint_bounds.origin.x.0 + hint_bounds.size.width.0
                <= line_bounds.origin.x.0 + line_bounds.size.width.0 + 0.5,
            "Tab hint ({hint_bounds:?}) overflowed line ({line_bounds:?})"
        );

        // A single click in the blank composer focuses it without accepting the prediction.
        let click_point = Point::new(Points(24.0), Points(10.0));
        app.press_at("text:\u{200b}", click_point).unwrap();
        app.wait_for("text:focused:true").unwrap();
        app.wait_for("text:draft:").unwrap();
        app.wait_for("label:Use suggestion").unwrap();

        // Single-clicking the Tab hint accepts the prediction and keeps focus in the composer.
        app.press("label:Use suggestion").unwrap();
        app.wait_for("text:draft:Looks good, run the full test suite and commit.").unwrap();
        app.wait_for("text:focused:true").unwrap();
        app.wait_for_gone("label:Use suggestion", Duration::from_secs(2)).unwrap();

        // Clear back to blank so the ghost prediction reappears, then double-click the blank
        // composer to accept it.
        app.press("label:Clear draft").unwrap();
        app.wait_for("label:Use suggestion").unwrap();
        app.wait_for("text:draft:").unwrap();

        app.press_at("text:\u{200b}", click_point).unwrap();
        app.press_at("text:\u{200b}", click_point).unwrap();
        app.wait_for("text:draft:Looks good, run the full test suite and commit.").unwrap();
        app.wait_for("text:focused:true").unwrap();
        app.wait_for_gone("label:Use suggestion", Duration::from_secs(2)).unwrap();

        // Enter sends the accepted prediction.
        app.press_key("enter").unwrap();
        app.wait_for("text:sent:Looks good, run the full test suite and commit.").unwrap();
    }

    #[test]
    fn sending_accepted_prediction_immediately_switches_to_working_placeholder() {
        use std::time::Duration;

        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn OptimisticSendPredictionLine() -> impl IntoElement {
            let draft = signal(String::new());
            let sending = signal(false);
            let sent = signal(String::new());
            let field = LineField::default();
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let line = Line {
                    draft,
                    quotes: signal(Vec::new()),
                    predicts: move || {
                        (!sending.get()).then(|| {
                            SharedString::from("Yes, add the instruction in `told.rs` and fix the subagent labels")
                        })
                    },
                    asks: move || {
                        if sending.get() {
                            "Say what to do next. It hears you while it works"
                        } else {
                            "Say more\u{2026}"
                        }
                    },
                    field,
                    ready: || true,
                    on_send: move |words| {
                        sending.set(true);
                        sent.set(words);
                    },
                    on_talk: None,
                    talking: None,
                    voice_level: None,
                    stop: None,
                    over: None,
                    has_files: None,
                    on_files: None,
                    on_choose_files: None,
                    takes_return: None,
                    naming: None,
                    picture_at: None,
                    spell_check: None,
                }
                .build(None::<View>, None::<View>, None::<View>);
                view().w_full().p_4().child(line).child(text(move || format!("sent:{}", sent.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<OptimisticSendPredictionLine>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(800.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Use suggestion").unwrap();

        // Accept the suggestion and press Enter to send it.
        app.press("label:Use suggestion").unwrap();
        app.wait_for_gone("label:Use suggestion", Duration::from_secs(2)).unwrap();
        app.press_key("enter").unwrap();

        app.wait_for("text:sent:Yes, add the instruction in `told.rs` and fix the subagent labels").unwrap();
        app.wait_for("text:\u{200b}Say what to do next. It hears you while it works").unwrap();
        assert!(
            app.screen().layout("label:Use suggestion").unwrap().is_none(),
            "ghost suggestion must not reappear after sending"
        );
    }

    #[test]
    fn fast_typing_before_enter_does_not_lose_trailing_characters() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn FastSendLine() -> impl IntoElement {
            let draft = signal(String::new());
            let sent = signal(String::new());
            let field = LineField::default();
            field.focus();
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let line = Line {
                    draft,
                    quotes: signal(Vec::new()),
                    predicts: || None,
                    asks: || "Say what you want\u{2026}",
                    field,
                    ready: || true,
                    on_send: move |words| sent.set(words),
                    on_talk: None,
                    talking: None,
                    voice_level: None,
                    stop: None,
                    over: None,
                    has_files: None,
                    on_files: None,
                    on_choose_files: None,
                    takes_return: None,
                    naming: None,
                    picture_at: None,
                    spell_check: None,
                }
                .build(None::<View>, None::<View>, None::<View>);
                view()
                    .w_full()
                    .p_4()
                    .child(line)
                    .child(text(move || format!("draft:{}", draft.get())))
                    .child(text(move || format!("sent:{}", sent.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<FastSendLine>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(800.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:line").unwrap();

        // Type the first part and let it settle, then type the final characters and Enter
        // in one coalesced burst (faster than the engine's async task turn).
        app.type_text("id:line", "Remove this stri").unwrap();
        app.wait_for("text:draft:Remove this stri").unwrap();
        app.press_keys(&["n", "g", "enter"]).unwrap();
        app.wait_for("text:sent:Remove this string").unwrap();
        app.wait_for("text:draft:").unwrap();

        // Typing an entire message and pressing Enter in a single burst must send every character.
        app.press_keys(&["h", "e", "l", "l", "o", "enter"]).unwrap();
        app.wait_for("text:sent:hello").unwrap();
        app.wait_for("text:draft:").unwrap();

        // Backspace edits coalesced with typing and Enter must also flush before sending.
        app.press_keys(&["t", "e", "s", "x", "backspace", "t", "enter"]).unwrap();
        app.wait_for("text:sent:test").unwrap();
        app.wait_for("text:draft:").unwrap();

        // A follow-up burst right after send must not lose its leading or trailing characters.
        app.press_keys(&["n", "e", "x", "t", "enter"]).unwrap();
        app.wait_for("text:sent:next").unwrap();
        app.wait_for("text:draft:").unwrap();
    }

    #[test]
    fn tv_remote_preset_shows_remote_right_hint_on_ghost_prediction() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::{
            keybindings::{Keybindings, KeybindingsConfig, Preset},
            plugins::tv_remote::{TV_REMOTE_PRESET_KEY, TvRemoteConfig, TvRemotePlugin},
        };

        #[component]
        fn RemoteHintLine() -> impl IntoElement {
            let kb = Keybindings::in_memory(KeybindingsConfig::default());
            let remote = TvRemotePlugin::new(kb);
            remote.set_active(true, TvRemoteConfig::default());
            kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
            let draft = signal(String::new());
            let field = LineField::default();
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                provide_context(kb);
                let line = Line {
                    draft,
                    quotes: signal(Vec::new()),
                    predicts: || Some(SharedString::from("Yes, fix it and add a regression test.")),
                    asks: || "Say what you want\u{2026}",
                    field,
                    ready: || true,
                    on_send: |_| {},
                    on_talk: None,
                    talking: None,
                    voice_level: None,
                    stop: None,
                    over: None,
                    has_files: None,
                    on_files: None,
                    on_choose_files: None,
                    takes_return: None,
                    naming: None,
                    picture_at: None,
                    spell_check: None,
                }
                .build(None::<View>, None::<View>, None::<View>);
                view().w_full().p_4().child(line).child(
                    nsh_base::button()
                        .test_id("use-default-preset")
                        .on_press(move || kb.set_preset(Preset::Default))
                        .child(text("DefaultPreset")),
                )
            })
        }

        let mut config = EngineConfig::new(Root::of::<RemoteHintLine>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(800.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Use suggestion").unwrap();
        app.wait_for("text:\u{25b6}").unwrap();

        app.press("id:use-default-preset").unwrap();
        app.wait_for("text:\u{21e5} Tab").unwrap();
    }

    #[test]
    fn phone_capsule_matches_tools_dock_height_with_external_plus_and_compact_actions() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::ui::button::{BarButton, capsule, capsule_button};

        #[component]
        fn CapsulePhoneLine() -> impl IntoElement {
            let high_ctx = signal(false);
            let tools = view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    capsule([
                        BarButton::new("t-settings", Icon::Settings, "gearshape", || "Settings".into(), || {}),
                        BarButton::new("t-gh", Icon::PullRequest, "arrow.triangle.pull", || "GitHub".into(), || {}),
                        BarButton::new("t-computer", Icon::Computer, "display", || "Computer".into(), || {}),
                        BarButton::new("t-quota", Icon::Gauge, "gauge.medium", || "Quota".into(), || {}),
                    ])
                    .test_id("tools-capsule"),
                )
                .child(view().test_id("tools-fab").child(capsule_button(BarButton::new(
                    "t-new",
                    Icon::Compose,
                    "square.and.pencil",
                    || "New session".into(),
                    || {},
                ))));
            let plus = PhoneComposerMenu {
                ways: || vec![Adding::Photos, Adding::Files],
                on_add: |_| {},
                takers: Vec::new,
                on_take: |_: &SharedString| {},
                title: || "For this session".into(),
                options: Vec::new,
                on_open: || {},
                on_choose: |_: &SharedString, _: &SharedString| {},
                folders: || None,
                on_open_folders: || {},
                context: move || {
                    Some(ContextSnapshot {
                        used: if high_ctx.get() { 164_000 } else { 40_000 },
                        size: 200_000,
                        cost_micro: None,
                        currency: None,
                        compactions: 0,
                        working: true,
                    })
                },
                on_compact: |_, _| {},
            }
            .build();
            let line = Line {
                draft: signal(String::new()),
                quotes: signal(Vec::new()),
                predicts: || None,
                asks: || "Say what to do next\u{2026}",
                field: LineField::default(),
                ready: || true,
                on_send: |_| {},
                on_talk: Some(Box::new(|| {})),
                talking: Some(signal(false)),
                voice_level: Some(signal(0.0_f32)),
                stop: Some(Stop { going: Box::new(|| true), on_stop: Box::new(|| {}) }),
                over: None,
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build_capsule(Some(plus), None::<View>)
            .test_id("the-line");
            view().w_full().p_4().gap_4().child(tools).child(line).child(
                nsh_base::button()
                    .test_id("raise-context")
                    .on_press(move || high_ctx.set(true))
                    .child(text("Raise context")),
            )
        }

        for (os, width) in [(Os::Ios, 390.0_f32), (Os::Ios, 375.0_f32), (Os::Ios, 320.0_f32), (Os::Android, 360.0_f32)]
        {
            let mut config = EngineConfig::new(Root::of::<CapsulePhoneLine>());
            config.environment.os = os;
            config.viewport = Size::new(Points(width), Points(800.0));
            let mut app = Headless::start(config).unwrap();
            app.wait_for("id:tools-capsule").unwrap();
            app.wait_for("id:tools-fab").unwrap();
            app.wait_for("id:phone-composer-capsule").unwrap();
            app.wait_for("id:capsule-plus").unwrap();
            app.wait_for("label:Talk").unwrap();
            app.wait_for("label:Stop").unwrap();

            let tools_capsule = app.screen().layout("id:tools-capsule").unwrap().unwrap().bounds;
            let tools_fab = app.screen().layout("id:tools-fab").unwrap().unwrap().bounds;
            let whole = app.screen().layout("id:the-line").unwrap().unwrap().bounds;
            let capsule_box = app.screen().layout("id:phone-composer-capsule").unwrap().unwrap().bounds;
            let plus = app.screen().layout("id:capsule-plus").unwrap().unwrap().bounds;
            let talk = app.screen().layout("label:Talk").unwrap().unwrap().bounds;
            let stop = app.screen().layout("label:Stop").unwrap().unwrap().bounds;

            let expected_h = if os == Os::Ios { 52.0 } else { 58.0 };
            let expected_action = if os == Os::Ios { 38.0 } else { 42.0 };
            assert!(
                (tools_capsule.size.height.0 - expected_h).abs() < 0.5
                    && (tools_fab.size.height.0 - expected_h).abs() < 0.5,
                "os={os:?}: tools dock should be {expected_h}pt tall, got pill={tools_capsule:?} fab={tools_fab:?}"
            );
            assert!(
                (whole.size.height.0 - tools_capsule.size.height.0).abs() < 0.5
                    && (capsule_box.size.height.0 - tools_capsule.size.height.0).abs() < 0.5,
                "os={os:?} width={width}: input capsule should match tools height ({expected_h}pt), got whole={whole:?} capsule={capsule_box:?}"
            );
            assert!(
                (plus.origin.y.0 - capsule_box.origin.y.0).abs() < 0.5,
                "os={os:?} width={width}: + ({plus:?}) and input capsule ({capsule_box:?}) should share top/bottom edges"
            );
            assert!(
                (plus.size.width.0 - expected_h).abs() < 0.5 && (plus.size.height.0 - expected_h).abs() < 0.5,
                "os={os:?} width={width}: external + should match {expected_h}x{expected_h}pt tools height, got {plus:?}"
            );
            assert!(
                plus.origin.x.0 + plus.size.width.0 < capsule_box.origin.x.0,
                "external + ({plus:?}) must sit outside to the left of capsule ({capsule_box:?})"
            );
            assert!(
                (talk.size.width.0 - expected_action).abs() < 0.5
                    && (talk.size.height.0 - expected_action).abs() < 0.5
                    && (stop.size.width.0 - expected_action).abs() < 0.5
                    && (stop.size.height.0 - expected_action).abs() < 0.5,
                "os={os:?} width={width}: Talk ({talk:?}) and Stop ({stop:?}) should be matching {expected_action}pt circles"
            );
            assert!(
                stop.origin.x.0 + stop.size.width.0 <= capsule_box.origin.x.0 + capsule_box.size.width.0 + 0.5,
                "os={os:?} width={width}: Stop ({stop:?}) overflowed capsule ({capsule_box:?})"
            );
            assert!(
                app.screen().layout("id:capsule-plus-alert").unwrap().is_none(),
                "context dot must stay hidden below 70%"
            );
            app.press("id:raise-context").unwrap();
            app.wait_for("id:capsule-plus-alert").unwrap();
        }
    }

    #[test]
    fn phone_capsule_voice_dictation_keeps_tools_height_and_sends() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn CapsuleVoiceLine() -> impl IntoElement {
            let draft = signal(String::new());
            let listening = signal(false);
            let sent = signal(String::new());
            let line = Line {
                draft,
                quotes: signal(Vec::new()),
                predicts: || None,
                asks: || "Say more\u{2026}",
                field: LineField::default(),
                ready: || true,
                on_send: move |words| sent.set(words),
                on_talk: Some(Box::new(move || listening.update(|v| *v = !*v))),
                talking: Some(listening),
                voice_level: Some(signal(0.5_f32)),
                stop: None,
                over: None,
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build_capsule(None::<View>, None::<View>);
            view()
                .w_full()
                .p_4()
                .child(line)
                .child(
                    nsh_base::button()
                        .test_id("dictate-words")
                        .on_press(move || draft.set("ship it".to_owned()))
                        .child(text("Dictate")),
                )
                .child(text(move || format!("sent:{}", sent.get())))
        }

        let mut config = EngineConfig::new(Root::of::<CapsuleVoiceLine>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Talk").unwrap();

        app.press("label:Talk").unwrap();
        app.wait_for("label:Stop listening").unwrap();
        let capsule = app.screen().layout("id:phone-composer-capsule").unwrap().unwrap().bounds;
        assert!(
            (capsule.size.height.0 - 52.0).abs() <= 1.0,
            "capsule height must stay 52pt while listening, got {capsule:?}"
        );

        app.press("id:dictate-words").unwrap();
        app.wait_for("label:Send").unwrap();
        app.press("label:Stop listening").unwrap();
        app.press("label:Send").unwrap();
        app.wait_for("text:sent:ship it").unwrap();
    }

    #[test]
    fn phone_capsule_quote_banner_is_concentric_and_aligned_with_capsule_actions() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn QuotedCapsuleLine() -> impl IntoElement {
            let quotes = signal(vec![Quote {
                words: "Committed `331dc907` on `w24` (rebased cleanly onto origin/main)".to_owned(),
                reply: String::new(),
            }]);
            let line = Line {
                draft: signal(String::new()),
                quotes,
                predicts: || None,
                asks: || "Ask about this\u{2026}",
                field: LineField::default(),
                ready: || true,
                on_send: |_| {},
                on_talk: Some(Box::new(|| {})),
                talking: Some(signal(false)),
                voice_level: Some(signal(0.0_f32)),
                stop: None,
                over: None,
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build_capsule(None::<View>, None::<View>);
            view().w_full().p_4().child(line)
        }

        for (os, width, expected_h, expected_action, expected_inset) in
            [(Os::Ios, 390.0_f32, 52.0_f32, 38.0_f32, 7.0_f32), (Os::Android, 360.0_f32, 58.0_f32, 42.0_f32, 8.0_f32)]
        {
            let mut config = EngineConfig::new(Root::of::<QuotedCapsuleLine>());
            config.environment.os = os;
            config.viewport = Size::new(Points(width), Points(844.0));
            let mut app = Headless::start(config).unwrap();
            app.wait_for("id:phone-composer-capsule").unwrap();
            app.wait_for("label:Ask without this").unwrap();
            app.wait_for("label:Talk").unwrap();

            let capsule = app.screen().layout("id:phone-composer-capsule").unwrap().unwrap().bounds;
            let quote = app.screen().layout("label:/^Quoted:/").unwrap().unwrap().bounds;
            let dismiss = app.screen().layout("label:Ask without this").unwrap().unwrap().bounds;
            let talk = app.screen().layout("label:Talk").unwrap().unwrap().bounds;

            // Quote pill is symmetrically inset from top, left, and right inside the outer capsule
            // (1pt border + capsule_inset()), preventing corners from bleeding across the outer curve.
            let left_inset = quote.origin.x.0 - capsule.origin.x.0;
            let right_inset = (capsule.origin.x.0 + capsule.size.width.0) - (quote.origin.x.0 + quote.size.width.0);
            let top_inset = quote.origin.y.0 - capsule.origin.y.0;
            assert!(
                (left_inset - expected_inset).abs() < 0.5
                    && (right_inset - expected_inset).abs() < 0.5
                    && (top_inset - expected_inset).abs() < 0.5,
                "os={os:?}: quote ({quote:?}) must sit symmetrically inset by {expected_inset}pt inside capsule ({capsule:?}); got L={left_inset}, R={right_inset}, T={top_inset}"
            );
            assert!(
                (quote.size.height.0 - expected_action).abs() < 0.5,
                "os={os:?}: quote pill height ({}) must match capsule action ({expected_action}pt)",
                quote.size.height.0
            );
            assert!(
                (dismiss.size.width.0 - expected_action).abs() < 0.5
                    && (dismiss.size.height.0 - expected_action).abs() < 0.5,
                "os={os:?}: quote close button ({dismiss:?}) must match {expected_action}x{expected_action}pt"
            );
            let dismiss_cx = dismiss.origin.x.0 + dismiss.size.width.0 / 2.0;
            let talk_cx = talk.origin.x.0 + talk.size.width.0 / 2.0;
            assert!(
                (dismiss_cx - talk_cx).abs() < 0.5,
                "os={os:?}: quote close center ({dismiss_cx}) must align with Talk center ({talk_cx})"
            );

            // Dismissing the quote collapses the capsule cleanly back to its single-row height.
            app.press("label:Ask without this").unwrap();
            app.wait_for_gone("label:Ask without this", std::time::Duration::from_secs(2)).unwrap();
            let collapsed = app.screen().layout("id:phone-composer-capsule").unwrap().unwrap().bounds;
            assert!(
                (collapsed.size.height.0 - expected_h).abs() < 0.5,
                "os={os:?}: collapsed capsule height must return to {expected_h}pt, got {collapsed:?}"
            );
        }
    }
}
