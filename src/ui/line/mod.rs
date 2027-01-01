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

pub use agent::{AgentMenu, Choosable, Taker, agent_tag};
pub use along::{Adding, Along, Shown, add_menu, along_row, file_size, this_device_label, went_along};
pub use branch::{BranchChoice, BranchMenu};
pub use composer::{
    Asked, Choosing, LineField, Offer, OfferPin, QuickAction, QuickActionKind, QuickActionsBar, ReplyNames, SendToHint,
    SendToList, SendToRow, SessionOffer, TeamDraftBar, TeamMemberPick, TeamProviderChoice, TeamProviderHost, TeamRow,
    add_team_model_row, offer_list, offer_list_pinnable, promote_team_button, reply_field, team_member_rows,
    team_pick_chip, team_toggle_chip,
};
pub use context::{ContextMeter, ContextNudgeBar, ContextSnapshot, context_nudge_reason};
pub use file_browser::{PickedRemoteFile, RemoteFilePicker};
pub(crate) use mention::ChipSurface;
pub use mention::{Fill, Mentions, Named, Naming, board_mention_chip, file_chip, session_chip, source_chip};
pub use phone_menu::{PhoneComposerMenu, PhoneTeamState};
pub use picker::{
    AUTO_MACHINE_KEY, CloudRepo, CloudReposPicker, CloudReposStatus, CloudReposView, Computer, MachinePicker,
    MoveAgent, MoveChoice, MoveComputer, MovePicker, MoveShown, MoveSwitch, MoveTiming, Place, WherePicker,
    just_chat_row,
};
pub use session_picker::{SessionContextPicker, SessionPlace};
pub use sidecar::{SidecarAccessPicker, SidecarBlockedBar, SidecarOptionChoice, SidecarRouteBar};

use crate::i18n::{Tr, tr, tr_args, tr_args_string};
use crate::ui::room;
use std::{path::PathBuf, rc::Rc};

use icebow_proto::Quote;
use nsh_base::theme;
use nsh_core::{element::FileDropEvent, keymap::When, prelude::*};

use self::composer::Composer;
use super::{
    button::{
        NavFocusable, capsule_action_size, capsule_commit_icon_button, capsule_height, capsule_inset,
        capsule_secondary_commit_icon_button, commit_icon_button, frosted, secondary_commit_icon_button,
        small_icon_button, small_icon_button_sized, uses_native_glass,
    },
    icons::{Icon, icon},
    motion,
    text::{STRONG, Type, label, unmarked},
    tokens::{self, Corner},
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
    pub talk: Option<Talk>,
    pub stop: Option<Stop>,
    pub over: Vec<AnyElement>,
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

/// Whether what goes over the Line floats on its own over the timeline, above the phone's
/// capsule, rather than sitting inside the Line's card.
pub fn afloat() -> bool {
    !is_desktop() && !room::panes()
}

/// The surface of one thing floating above the phone's capsule ([`afloat`]): glass, frosted where
/// there is none. Its shape is the caller's.
pub fn afloat_surface(thing: View) -> View {
    frosted(thing)
}

/// Says what goes into the message, in place of typing it.
pub struct Talk {
    /// Starts to listen, or stops.
    pub on_talk: Box<dyn Fn()>,
    pub listening: Signal<bool>,
    /// How loud it is, from 0 to 1.
    pub level: Signal<f32>,
    /// Why what is said can't be made out now, if it can't.
    pub waits: Box<dyn Fn() -> Option<SharedString>>,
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
        let is_video_quote = picture.as_ref().is_some_and(|(name, _)| crate::timeline::is_video(name));
        let has_picture = picture.is_some() && !is_video_quote;
        let flat = |words: &str| words.split_whitespace().collect::<Vec<_>>().join(" ");
        let role = quote.with_untracked(|quote| {
            quote.quoted_sidecar().map(|(handle, body)| (handle.to_owned(), flat(&unmarked(body))))
        });
        let what = match (&picture, &role) {
            (Some((name, _)), _) if is_video_quote => name.clone(),
            (Some((name, _)), _) if name.is_empty() => "a picture".to_owned(),
            (Some((name, _)), _) => tr_args_string("app.ui_line.the_picture_name", &[("name", &name)]),
            (None, Some((handle, body))) => format!("@{handle}: {body}"),
            (None, None) => quote.with_untracked(|quote| quote.words.clone()),
        };
        // A quote is known by its words, so what it quotes stays what it was.
        let (pictured, role_words) =
            (picture.as_ref().map(|(name, _)| name.clone()), role.as_ref().map(|(_, body)| body.clone()));
        let said = move || match (&pictured, &role_words) {
            (Some(name), _) if name.is_empty() => tr("app.ui_line.picture"),
            (Some(name), _) => SharedString::from(name.clone()),
            (None, Some(body)) => SharedString::from(body.clone()),
            (None, None) => SharedString::from(format!("\u{201c}{}\u{201d}", quote.with(|quote| flat(&quote.words)))),
        };
        let role_tag = role.as_ref().map(|(handle, _)| SharedString::from(handle.to_owned()));
        let reply = move || SharedString::from(quote.with(|quote| flat(&quote.reply)));
        let replied = move || quote.with(|quote| !quote.reply.trim().is_empty());
        let name = move || {
            quote.with(|quote| match quote.reply.trim() {
                "" => tr_args("app.ui_line.quoted_what", &[("what", &what)]),
                reply => {
                    tr_args("app.ui_line.quoted_what_with_your_reply_reply", &[("what", &what), ("reply", &reply)])
                }
            })
        };
        let failed = signal(false);
        let mark = match (&picture, &role) {
            (Some(_), _) if is_video_quote => view()
                .flex_shrink_0()
                .text_color(crate::ui::paint::MUTED_FG)
                .child(icon(Icon::Video, 13.0))
                .into_element(),
            (Some((_, address)), _) => {
                let address = address.clone();
                let picture_at = picture_at.clone();
                let side = if room::fingers() { 24.0 } else { 20.0 };
                dynamic(move || {
                    let src = (!failed.get()).then(|| picture_at.as_ref().and_then(|at| at(&address))).flatten();
                    match src {
                        Some(src) => view()
                            .size(px(side))
                            .flex_shrink_0()
                            .when(capsule, |v| v.rounded_full())
                            .when(!capsule, |v| v.rounded(crate::ui::paint::CORNER_SM))
                            .overflow_hidden()
                            .border_1()
                            .border_color(crate::ui::paint::BORDER)
                            .bg(crate::ui::paint::CARD)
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
                            .text_color(crate::ui::paint::MUTED_FG)
                            .child(icon(Icon::Photo, 13.0))
                            .into_element(),
                    }
                })
                .into_element()
            }
            (None, Some(_)) => {
                view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::At, 13.0)).into_element()
            }
            (None, None) => view()
                .flex_shrink_0()
                .text_color(crate::ui::paint::MUTED_FG)
                .child(icon(Icon::Quote, 13.0))
                .into_element(),
        };
        let capsule_h = capsule_action_size();
        view()
            .flex_row()
            .items_center()
            .gap_2()
            .when(capsule, |v| {
                let lead_pad = if has_picture { ((capsule_h - 24.0) / 2.0).max(6.0) } else { 12.0 };
                v.h(px(capsule_h)).pl(px(lead_pad)).pr_0().rounded_full()
            })
            .when(!capsule, |v| v.pl_2p5().pr_0().rounded(crate::ui::paint::CORNER_MD))
            .bg(crate::ui::paint::MUTED)
            .accessible(true)
            .label(name)
            .child(mark)
            .child(role_tag.map(|tag| {
                label(tag, Type::Step)
                    .font_weight(STRONG)
                    .number_of_lines(1)
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::FOREGROUND)
            }))
            .child(
                label(said, Type::Step)
                    .number_of_lines(1)
                    .flex_grow(move || if replied() { 0.0_f32 } else { 1.0 })
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(crate::ui::paint::MUTED_FG),
            )
            .child(when(replied, move || {
                label(reply, Type::Step)
                    .number_of_lines(1)
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(crate::ui::paint::FOREGROUND)
            }))
            .child({
                let gone_nav = gone.clone();
                let close = if capsule {
                    small_icon_button_sized(Icon::Close, capsule_h, || tr("app.ui_line.ask_without_this"))
                        .rounded_full()
                } else {
                    small_icon_button(Icon::Close, || tr("app.ui_line.ask_without_this"))
                        .rounded(crate::ui::paint::CORNER_MD)
                };
                close
                    .on_press(move || quotes.update(|quotes| quotes.retain(|kept| kept.words != gone)))
                    .nav_focus_in_scope(1, 60, false, move || {
                        quotes.update(|quotes| quotes.retain(|kept| kept.words != gone_nav));
                        true
                    })
            })
    };
    when(
        move || quotes.with(|quotes| !quotes.is_empty()),
        move || view().gap_1().child(each(move || quotes.get(), |quote: &Quote| quote.words.clone(), one.clone())),
    )
}

struct LineInner {
    draft: Signal<String>,
    quotes: Signal<Vec<Quote>>,
    predicts: Stored<Rc<dyn Fn() -> Option<SharedString>>>,
    asks: Reactive<SharedString>,
    handle: LineField,
    ready: Stored<Rc<dyn Fn() -> bool>>,
    on_send: Stored<Rc<dyn Fn(String)>>,
    talk: Option<Talk>,
    stop: Option<Stop>,
    over: Vec<AnyElement>,
    has_files: Option<Box<dyn Fn() -> bool>>,
    on_files: Option<Box<dyn Fn(Given)>>,
    on_choose_files: Option<Box<dyn Fn()>>,
    takes_return: Option<Box<dyn Fn() -> bool>>,
    naming: Option<Naming>,
    picture_at: Option<PictureAt>,
    spell_check: Option<Rc<dyn Fn() -> bool>>,
    adds: Option<AnyElement>,
    agent: Option<AnyElement>,
    scope: Option<AnyElement>,
    under: Option<AnyElement>,
    capsule: bool,
}

impl<Predicts, Asks, Ready, Send> Line<Predicts, Asks, Ready, Send>
where
    Predicts: Fn() -> Option<SharedString> + Copy + 'static,
    Asks: IntoReactive<SharedString> + 'static,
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
        self.build_inner(adds, agent, scope, None::<View>, false)
    }

    /// Compact phone capsule Line: a single-row pill matching the bottom tools [`super::capsule`]
    /// height beside an external circular `+` button (`plus`), with any active `top_scope` (such
    /// as new-session folder/branch chips) tucked above the capsule and any active `under` (such
    /// as running-task, dev-server, sidecar, or pull-request chips) tucked underneath only when
    /// present.
    pub fn build_capsule<P: IntoElement, S: IntoElement, U: IntoElement>(
        self,
        plus: Option<P>,
        top_scope: Option<S>,
        under: Option<U>,
    ) -> View {
        self.build_inner(plus, None::<View>, top_scope, under, true)
    }

    fn build_inner<A: IntoElement, G: IntoElement, S: IntoElement, U: IntoElement>(
        self,
        adds: Option<A>,
        agent: Option<G>,
        scope: Option<S>,
        under: Option<U>,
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
            talk,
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
        build_line(LineInner {
            draft,
            quotes,
            predicts: stored(Rc::new(predicts)),
            asks: asks.into_reactive(),
            handle,
            ready: stored(Rc::new(ready)),
            on_send: stored(Rc::new(on_send)),
            talk,
            stop,
            over,
            has_files,
            on_files,
            on_choose_files,
            takes_return,
            naming,
            picture_at,
            spell_check,
            adds: adds.map(IntoElement::into_element),
            agent: agent.map(IntoElement::into_element),
            scope: scope.map(IntoElement::into_element),
            under: under.map(IntoElement::into_element),
            capsule,
        })
    }
}

fn build_line(inner: LineInner) -> View {
    let LineInner {
        draft,
        quotes,
        predicts,
        asks,
        handle,
        ready,
        on_send,
        talk,
        stop,
        over,
        has_files,
        on_files,
        on_choose_files,
        takes_return,
        naming,
        picture_at,
        spell_check,
        adds,
        agent,
        scope,
        under,
        capsule,
    } = inner;
    let predicts = move || predicts.get()();
    let ready = move || ready.get()();
    let on_send = move |text| on_send.get()(text);
    if let Some(naming) = &naming {
        provide_context(naming.clone());
    }
    let on_files: Option<Rc<dyn Fn(Given)>> = on_files.map(Rc::from);
    let fingers = room::fingers();
    let capsule_action = capsule_action_size();
    let least = if capsule { capsule_action } else { room::control() };
    let attached = computed(move || has_files.as_ref().is_some_and(|has| has()));
    let replied = move || quotes.with(|quotes| quotes.iter().any(|quote| !quote.reply.trim().is_empty()));
    let has_role_quote = move || quotes.with(|quotes| quotes.iter().any(|quote| quote.quoted_sidecar().is_some()));
    // A memo: the buttons that follow it change only when the Line empties or fills, not
    // with every letter typed.
    let empty = computed(move || {
        draft.with(|text| text.trim().is_empty())
            && !handle.is_composing()
            && !replied()
            && !has_role_quote()
            && !attached.get()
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
    let has_prediction = computed(move || ghost().is_some());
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
    let size = room::prose();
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
    // Capture the counter at mount time so lifting `LineField` across a fold/unfold rebuild does
    // not replay a previous Return press.
    let last_soft_return = std::cell::Cell::new(untracked(|| handle.soft_returned()));
    effect(move || {
        let now = handle.soft_returned();
        if now != last_soft_return.replace(now)
            && now > 0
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
    let editor_asks = asks.clone();
    let placeholder = move || {
        if capsule || ghost().is_some() { String::new() } else { editor_asks.get().to_string() }
    };
    let field = Composer {
        draft,
        returned,
        chose_files,
        blank,
        handle,
        on_files: on_files.clone(),
        naming,
        spell_check,
        has_prediction,
        accepted_prediction,
    }
    .build(placeholder, size, LINE, least, capsule);
    let capsule_placeholder = capsule.then(|| {
        let asks = asks.clone();
        when(
            move || blank.get() && ghost().is_none(),
            move || {
                let asks = asks.clone();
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
                        text(move || asks.get())
                            .text_size(px(size))
                            .number_of_lines(1_u32)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .pointer_events(PointerEvents::None)
                            .text_color(crate::ui::paint::MUTED_FG),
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
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .child((!fingers).then(|| {
                    let kb = crate::keybindings::current_keybindings();
                    let badge = move || {
                        kb.and_then(|kb| {
                            let info = kb.primary_badge_info(crate::keybindings::ActionId::ComposerAcceptPrediction)?;
                            if info.plugin_icon.is_some() && kb.nav().mode() != crate::keybindings::NavMode::Session {
                                return None;
                            }
                            Some(info)
                        })
                    };
                    let plugin_icon = move || badge().and_then(|b| b.plugin_icon).map(Icon::of_input_plugin);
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
                        .rounded(crate::ui::paint::CORNER_SM)
                        .pointer_events(PointerEvents::Auto)
                        .text_color(|| theme().muted_foreground.opacity(0.7))
                        .transition_all()
                        .duration(motion::INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                        .active(move |s| {
                            s.bg(crate::ui::paint::BORDER).text_color(crate::ui::paint::FOREGROUND).scale(scale)
                        })
                        .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)))
                        .accessibility_label(|| Some(tr("app.ui_line.use_suggestion")))
                        .on_press(take)
                        .nav_focus_scoped(crate::keybindings::NavZone::Session, 1, 800, false, move || {
                            take();
                            true
                        })
                        .child(dynamic(move || plugin_icon().map(|ic| icon(ic, 10.0))))
                        .child(label(hint_text, Type::Micro).font_weight(FontWeight::MEDIUM));
                    view()
                        .ml(px(2.0))
                        .flex_shrink_0()
                        .pointer_events(PointerEvents::Auto)
                        .child(crate::ui::button::bindable(crate::keybindings::ActionId::ComposerAcceptPrediction, btn))
                }))
        },
    );
    let field = view().relative().flex_1().min_w(px(0.0)).child(field).child(capsule_placeholder).child(ghost_overlay);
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
                    .border_color(crate::ui::paint::BORDER)
                    .child(
                        label(Tr("app.ui_line.use"), Type::Meta)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(crate::ui::paint::MUTED_FG),
                    );
                let btn_h = if capsule { capsule_action } else { room::small() };
                let reach_y = ((room::touch_target() - btn_h) / 2.0).max(0.0);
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
    let (listens, level) = talk.as_ref().map(|talk| (talk.listening, talk.level)).unzip();
    let listening = move || listens.is_some_and(|listens| listens.get());
    let stops = move || !listening() && going.get() && empty();
    let line_owner = Owner::current();
    let can_talk = talk.is_some();
    let (on_talk, waits) = talk.map(|Talk { on_talk, waits, .. }| (on_talk, waits)).unzip();
    let on_talk: Option<Rc<dyn Fn()>> = on_talk.map(|talk| Rc::new(move || line_owner.run(&talk)) as Rc<dyn Fn()>);
    // Why what is said can't be made out yet, which a press tells of too.
    let waits = computed(move || waits.as_ref().and_then(|waits| waits()));
    let talk_name = move || match waits.get() {
        Some(why) => SharedString::from(format!("{} \u{00b7} {why}", tr("app.ui_line.talk"))),
        None => tr("app.ui_line.talk"),
    };
    let talks = move || !listening() && !stops() && can_talk && fingers && empty();
    let show_commit = move || !listening() || !empty();
    let glyph = move || match (stops(), talks()) {
        (true, _) => Icon::StopFilled,
        (_, true) => Icon::Talk,
        _ => Icon::Send,
    };
    let name = move || match (stops(), talks()) {
        (true, _) => tr("app.ui_line.stop"),
        (_, true) => talk_name(),
        _ => tr("app.ui_line.send"),
    };
    let talk_commit = on_talk.clone();
    let on_stop: Option<Rc<dyn Fn()>> = on_stop.map(Rc::from);
    let stops_memo = computed(stops);
    let commit_id = handle.id;
    let commit =
        when(show_commit, move || {
            let on_stop = on_stop.clone();
            let talk_commit = talk_commit.clone();
            // Keep one stable button instance across `stops` / `talks` / `send` state transitions
            // so taps never land on a mid-remount button when a turn completes right before press.
            let do_commit = Rc::new(move || match (&on_stop, &talk_commit) {
                (Some(stop), _) if stops() => stop(),
                (_, Some(talk)) if talks() => talk(),
                _ => send(),
            });
            let do_commit_press = Rc::clone(&do_commit);
            let do_commit_remote = Rc::clone(&do_commit);
            let is_disabled = move || !ready() || (!stops() && !talks() && empty());
            let state_marker = dynamic(move || {
                let suffix = if stops_memo.get() { "stop" } else { "send" };
                view()
                    .absolute()
                    .inset(px(0.0))
                    .pointer_events(PointerEvents::None)
                    .test_id(&format!("{commit_id}-{suffix}"))
            });
            let scale = motion::press_scale(true);
            let btn =
                if capsule { capsule_commit_icon_button(glyph, name) } else { commit_icon_button(glyph, name) }
                    .hover(move |s| {
                        s.bg(move || {
                            if stops_memo.get() { theme().destructive } else { tokens::ink(tokens::Ink::PrimaryHover) }
                        })
                    })
                    .active(move |s| {
                        s.bg(move || {
                            if stops_memo.get() { theme().destructive } else { tokens::ink(tokens::Ink::PrimaryHover) }
                        })
                        .opacity(0.88)
                        .scale(scale)
                    })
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
                    )
                    .child(state_marker);
            crate::ui::button::bindable(crate::keybindings::ActionId::ComposerSend, btn)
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
                        let level = level.map_or(0.0, |level| level.get()).clamp(0.0, 1.0);
                        let h = if reduce_motion() {
                            idle
                        } else {
                            (idle + level * (18.0 - idle) * weight).clamp(4.0, 18.0)
                        };
                        px(h)
                    })
                    .rounded_full()
                    .bg(crate::ui::paint::DESTRUCTIVE)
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
            .accessibility_label(|| Some(tr("app.ui_line.stop_listening")))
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
            .child(
                label(Tr("common.done"), Type::Meta)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(crate::ui::paint::DESTRUCTIVE),
            );
        if is_desktop() {
            pill
        } else {
            let reach = ((room::touch_target() - pill_height) / 2.0).max(0.0);
            pill.hit_slop(EdgeInsets { top: px(reach), right: px(4.0), bottom: px(reach), left: px(4.0) })
        }
    });
    let talk_extra = on_talk.map(|talk| {
        when(
            move || !listening() && !talks(),
            move || {
                let talk = talk.clone();
                let button = match capsule {
                    true => capsule_secondary_commit_icon_button(Icon::Talk, talk_name),
                    false => secondary_commit_icon_button(Icon::Talk, talk_name),
                };
                let button = button.style_when(move || waits.get().is_some(), |s| s.opacity(0.5));
                crate::ui::button::bindable(crate::keybindings::ActionId::ComposerTalk, button.on_press(move || talk()))
            },
        )
    });
    let capsule_pad = capsule_inset();
    let capsule_radius = capsule_height() / 2.0;
    let line = view()
        .when(capsule, |v| v.flex_1().min_w(px(0.0)).p(px(capsule_pad)).rounded(px(capsule_radius)))
        .when(!capsule, |v| v.p_2p5().rounded(|| tokens::corner(Corner::Largest)))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out();
    // The phone capsule floats over the timeline, so it is of glass (frosted where there is
    // none), whose edge the system draws: no ring of our own on top of it.
    let line = if capsule && uses_native_glass() {
        frosted(line)
    } else {
        let line = if capsule { frosted(line) } else { line.border_1().bg(crate::ui::paint::CARD).shadow_sm() };
        line.border_color(crate::ui::paint::BORDER)
            .focus_within(|s| {
                s.border_color(crate::ui::paint::RING).outline(px(2.0)).outline_color(|| theme().ring.opacity(0.14))
            })
            .style_when(listening, |s| s.border_color(|| theme().destructive.opacity(0.45)))
    };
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
            .style_when(move || held.get(), |s| s.border_color(crate::ui::paint::RING).bg(crate::ui::paint::SELECTION)),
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
        return view().gap_1p5().children(over).child(scope).child(row).child(under);
    }
    // On a touch screen a press beside the buttons is still in the Line: it puts the keyboard
    // in the field rather than away, as a press anywhere else does.
    let between = view().flex_1().self_stretch().accessibility_elements_hidden(true);
    let between = match is_desktop() {
        true => between,
        false => between.on_press(move || handle.focus()),
    };
    let actions =
        view().flex_row().flex_shrink_0().items_center().gap_2().child(listening_pill).child(talk_extra).child(commit);
    let controls = view().flex_row().items_center().gap_1().child(adds).child(agent).child(between).child(actions);
    let line = line.gap_1().child(about).children(over).child(field).child(controls);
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

#[cfg(test)]
mod tests;
