use crate::timeline::HostClock;
use crate::ui::room;
use std::{rc::Rc, time::Duration};

use icebow_proto::{
    Quote, SessionId,
    session_error::{AgentError, AgentErrorKind, parse_executor_error},
};
use nsh_base::{
    ButtonElement, TextViewCodeAction, TextViewElement, TextViewPart, TextViewParts, TextViewStyles, text_view,
    text_view::{CustomNode, MarkdownOptions},
    theme,
};
use nsh_core::{
    element::{Style, StyleRefinement},
    prelude::*,
};

mod card_blocks;
mod compaction;
mod drawing;
mod hand_back;
mod notice;
mod places;
mod said;
mod work;

pub use card_blocks::KeptInputs;
pub use hand_back::HandBack;
pub use places::{Finding, Marks};
use said::{said, swipe_to_quote};
pub use work::Unfolded;
use work::work;
mod plugin_card;
pub(in crate::ui) mod prose;
pub(super) mod step;
mod subagents;
pub(in crate::ui) mod todos;
mod words;

pub(crate) use notice::StartedCards;
pub use notice::board::TeamBoardCards;
pub use notice::{RoleCardStatus, RoleCards};
pub use plugin_card::PluginEmblems;
pub use said::{ScheduledTurnContext, ScheduledTurnInfo};
pub use words::{BUILTIN_HANDLES as BOARD_BUILTIN_HANDLES, known_board_handles};

use self::{
    compaction::compaction_divider,
    drawing::{drawn, flowchart, flowcharts},
    notice::{
        AutomatedNotice, Tone, automated_card, automated_card_with,
        background::{BackgroundKind, BackgroundNotice, background_card, parse_background_notice},
        board::{board_update_view, is_board_update},
        parse_automated, role_notice, spawned_notice,
    },
    plugin_card::plugin_card,
    prose::{Raised, quotable, runnable},
};
use super::{error_card::executor_error_card, moving::moved_line};
use crate::{
    i18n::{Tr, tr, tr_args, tr_string},
    keybindings::ActionId,
    timeline::{
        Answer, Back, Block, CanvasCard, CompactionCard, Entry, Fork, Going, Picture, PluginCardData, Reply, RoleCard,
        Said, SpawnedCard, Stands, Visual, Work, ago,
    },
    ui::{
        button::{
            NavFocusable, Size as ButtonSize, Variant, action_badge, button, focus_ring, icon_text_button_of,
            message_act,
        },
        icons::{Icon, icon},
        line::{ChipSurface, Fill, Naming},
        motion,
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

/// Callback that renders an inline Canvas card with a reactive card signal and fallback builder.
pub type InlineCanvasRenderFn = Rc<dyn Fn(Rc<dyn Fn() -> CanvasCard>, Rc<dyn Fn() -> AnyElement>) -> AnyElement>;

/// Optional context provided by a live session screen so [`history`] can render inline interactive
/// Canvas / MCP App cards directly in the timeline (falling back to the compact Stage launcher
/// card when absent or when a Canvas is Stage-only).
#[derive(Clone)]
pub struct InlineCanvasRenderer {
    pub render: InlineCanvasRenderFn,
}

fn canvas_card(shown: impl Fn() -> CanvasCard + Copy + 'static, on_go: impl Fn(Going) + Copy + 'static) -> View {
    let title = move || {
        let card = shown();
        if card.title.is_empty() { card.id } else { card.title }
    };
    let card_btn = nsh_base::button()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3p5()
        .py_3()
        .rounded(crate::ui::paint::CORNER_LG)
        .bg(crate::ui::paint::CARD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(tr_args("sessions.turn.canvas.open_a11y", &[("title", &title())])))
        .on_press(move || {
            let card = untracked(shown);
            on_go(Going::Canvas { producer: card.producer, id: card.id });
        })
        .nav_focus_in_scope(10, 20, false, move || {
            let card = untracked(shown);
            on_go(Going::Canvas { producer: card.producer, id: card.id });
            true
        })
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2p5()
                .min_w_0()
                .flex_1()
                .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Canvas, 16.0)))
                .child(label(title, Type::Step).font_weight(STRONG).min_w_0().flex_1()),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .text_color(crate::ui::paint::MUTED_FG)
                .child(label(Tr("common.open"), Type::Micro))
                .child(icon(Icon::ChevronRight, 14.0)),
        );
    view().w_full().child(card_btn)
}
const TICKS: Duration = Duration::from_secs(1);
const MINUTES: Duration = Duration::from_secs(30);
const COPIED: Duration = Duration::from_millis(1500);

const FORK_SAID: &str = "sessions.turn.act.fork_said_about";
const FORK_REPLY: &str = "sessions.turn.act.fork_reply_about";
const REWIND: &str = "sessions.turn.act.rewind_about";
const EDIT: &str = "sessions.turn.act.edit_about";

fn clock() -> Signal<f64> {
    every(TICKS)
}

fn every(tick: Duration) -> Signal<f64> {
    let active = crate::keybindings::PaneActive::current();
    HostClock::provided().every(tick, move || active.is_none_or(|gate| gate.get()))
}

fn copy_act(words: impl Fn() -> SharedString + 'static) -> ButtonElement {
    let owner = Owner::current();
    let copied = signal(false);
    message_act(move || if copied.get() { Icon::Check } else { Icon::Copy }, "common.copy", None).on_press(move || {
        drop(set_clipboard_text(words().to_string()));
        if !copied.try_set(true) {
            return;
        }
        owner.run(|| {
            drop(spawn(async move {
                timer(COPIED).await;
                let _ = copied.try_set(false);
            }));
        });
    })
}

fn send_to_main_act(words: impl Fn() -> SharedString + 'static, send: Rc<dyn Fn(&str)>) -> View {
    let sent = signal(false);
    let do_send = Rc::new(move || {
        let text = words();
        if text.trim().is_empty() {
            return;
        }
        sent.set(true);
        spawn(async move {
            timer(COPIED).await;
            // A key or a remote's OK leaves this running after the button is gone.
            let _ = sent.try_set(false);
        });
        // Last, as opening the main chat can take this button away.
        send(text.as_str());
    });
    let do_send_nav = Rc::clone(&do_send);
    let at = element_ref();
    let ok_quotes = HandBack::current().map(|all| all.offer(at, do_send.clone()));
    let act = icon_text_button_of(
        Variant::Default,
        ButtonSize::Xs,
        move || if sent.get() { Icon::Check } else { Icon::Quote },
        move || if sent.get() { tr("sessions.turn.act.quoted") } else { tr("sessions.turn.act.quote_in_main") },
    )
    .test_id("reply-send-to-main")
    .accessibility_label(|| Some(tr("sessions.turn.act.quote_in_main_a11y")))
    .on_press(move || do_send())
    .nav_focus_in_scope(10, 45, false, move || {
        do_send_nav();
        true
    })
    .child(ok_quotes.map(|quotes| action_badge(ActionId::CardPrimary, false, quotes)));
    view().element_ref(&at).child(act)
}

fn when_said(at: impl Fn() -> u64 + 'static, now: Signal<f64>) -> impl IntoElement {
    let at = Rc::new(at);
    let has_at = at.clone();
    when(
        move || has_at() != 0,
        move || {
            let at = at.clone();
            let says = move || match at() {
                0 => SharedString::default(),
                at => ago(now.get(), at).into(),
            };
            label(says, Type::Meta).px_1().number_of_lines(1).text_color(crate::ui::paint::MUTED_FG)
        },
    )
}

fn acts(row: View, shown: impl Fn() -> bool + Copy + 'static) -> View {
    row.flex_row()
        .items_center()
        .gap_0p5()
        .opacity(0.0)
        .pointer_events(PointerEvents::None)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .group_hover(|s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
        .focus_within(|s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
        .style_when(shown, |s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
}

fn said_acts(
    words: impl Fn() -> SharedString + Copy + 'static,
    at: impl Fn() -> u64 + Copy + 'static,
    back: impl Fn() -> Option<Back> + Copy + 'static,
    now: Signal<f64>,
    shown: Signal<bool>,
    on_go: impl Fn(Going) + Copy + 'static,
) -> View {
    let said = move || back().map(|back| back.said).unwrap_or_default();
    let fork = when(
        move || back().is_some_and(|back| back.fork),
        move || {
            message_act(|| Icon::Fork, "sessions.turn.act.fork_from_here", Some(FORK_SAID))
                .on_press(move || on_go(Going::Fork { before: Some(said()), words: Some(words()) }))
        },
    );
    let rewinds = move || back().is_some_and(|back| back.rewind);
    let rewind = when(rewinds, move || {
        message_act(|| Icon::Rewind, "sessions.turn.act.rewind_to_here", Some(REWIND))
            .on_press(move || on_go(Going::Rewind { to: said(), files: false }))
    });
    let edit = when(rewinds, move || {
        message_act(|| Icon::Edit, "common.edit", Some(EDIT)).on_press(move || on_go(Going::Edit(said(), words())))
    });
    let copy = when(move || !words().trim().is_empty(), move || copy_act(words));
    let row = view().child(when_said(at, now)).child(fork).child(rewind).child(edit).child(copy);
    acts(row, move || shown.get())
}

fn reply_acts(
    reply: impl Fn() -> Option<Reply> + Copy + 'static,
    now: Signal<f64>,
    shown: Signal<bool>,
    on_go: impl Fn(Going) + Copy + 'static,
) -> View {
    let fork = move || reply().and_then(|reply| reply.fork);
    let forks = when(
        move || fork().is_some(),
        move || {
            let before = move || match fork() {
                Some(Fork::Before(said)) => Some(said),
                Some(Fork::Latest) | None => None,
            };
            message_act(|| Icon::Fork, "sessions.turn.act.fork_from_here", Some(FORK_REPLY))
                .on_press(move || on_go(Going::Fork { before: before(), words: None }))
        },
    );
    let whole = move || reply().map(|reply| reply.whole).unwrap_or_default();
    let menu_open = signal(false);
    let plugin_acts = use_context::<crate::ui::ReplyPluginActions>().map(|pa| {
        let items = stored(pa.items);
        let run = pa.run;
        let pick: crate::ui::RunPluginActionFn = Rc::new(move |key, on_done| {
            let turn = untracked(reply).and_then(|r| r.turn);
            run(key, turn, on_done);
        });
        crate::ui::plugin_actions_button(
            crate::ui::PluginActionsStyle::Message,
            move || items.with(|f| f()),
            pick,
            || Placement::Bottom,
            Align::Start,
            Some(menu_open),
            "reply-plugin-actions",
        )
    });
    let secondary = acts(
        view()
            .child(copy_act(whole))
            .child(forks)
            .child(plugin_acts)
            .child(when_said(move || reply().map_or(0, |reply| reply.at), now)),
        move || shown.get() || menu_open.get(),
    );
    let send_main = use_context::<RoleCards>().map(|roles| {
        let has_main = roles.has_main;
        let send = roles.send_to_main;
        when(move || has_main() && !whole().trim().is_empty(), move || send_to_main_act(whole, send.clone()))
    });
    view().flex_row().items_center().gap_2().pt_0p5().child(send_main).child(secondary)
}

fn note(
    words: impl Fn() -> SharedString + 'static,
    live: Memo<bool>,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> View {
    let words = Rc::new(words);
    let words_stream = Rc::clone(&words);
    let words_stream_q = Rc::clone(&words);
    let words_done = Rc::clone(&words);
    let words_done_q = Rc::clone(&words);
    view().child(
        when(
            move || live.get(),
            move || {
                let words = Rc::clone(&words_stream);
                let words_q = Rc::clone(&words_stream_q);
                quotable(told_streaming(move || words(), on_run).gap_1p5(), move || words_q(), on_ask)
            },
        )
        .otherwise(move || {
            let words = Rc::clone(&words_done);
            let words_q = Rc::clone(&words_done_q);
            quotable(told(move || words(), on_run).gap_1p5(), move || words_q(), on_ask)
        }),
    )
}

/// Live streaming agent prose: uses `MarkdownOptions { streaming: true }` + native `CodeParts`
/// incremental syntax highlighting and native line numbers so streaming tokens avoid full re-parse
/// and re-highlighting of completed paragraphs and settled code lines instead of tearing down
/// nested `TextView` + `syntect` blocks on every token.
fn told_streaming(
    words: impl Fn() -> SharedString + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> TextViewElement {
    let written = move |fenced: SharedString| runnable(prose(move || fenced.clone()), on_run).into_element();
    let options = MarkdownOptions { streaming: true, ..MarkdownOptions::default() };
    let shown = words::reading(styled(text_view()), words, options, vec![flowcharts()], Fill::Page);
    shown
        .code_line_numbers(true)
        .code_block_actions(vec![TextViewCodeAction::new("copy").with_label(tr("common.copy"))])
        .render_custom(move |node: &CustomNode| flowchart(node, written))
}

/// The agent's words: prose, its shell commands runnable, its flowcharts drawn, the sessions and
/// files it names chips that open them, its pictures set apart.
fn told(words: impl Fn() -> SharedString + 'static, on_run: impl Fn(SharedString) + Copy + 'static) -> TextViewElement {
    let written = move |fenced: SharedString| runnable(prose(move || fenced.clone()), on_run).into_element();
    let shown = words::reading(styled(text_view()), words, MarkdownOptions::default(), vec![flowcharts()], Fill::Page);
    runnable(shown, on_run).render_custom(move |node: &CustomNode| flowchart(node, written))
}

fn prose(words: impl Fn() -> SharedString + 'static) -> TextViewElement {
    styled(text_view()).markdown(move || Some(words()))
}

fn styled(shown: TextViewElement) -> TextViewElement {
    shown.text_size(px(room::prose())).line_height(px(room::prose_line())).text_color(crate::ui::paint::FOREGROUND)
}

type BlocksFn = Stored<Rc<dyn Fn() -> Rc<Vec<Block>>>>;
type LookAllFn = Rc<dyn Fn(Vec<(SharedString, SharedString)>, usize)>;

#[derive(Clone, Copy)]
pub(super) struct TurnActions {
    ask: Stored<Rc<dyn Fn(Quote)>>,
    look: Stored<LookAllFn>,
    go: Stored<Rc<dyn Fn(Going)>>,
    run: Stored<Rc<dyn Fn(SharedString)>>,
    read: Stored<Rc<dyn Fn(SharedString)>>,
}

impl TurnActions {
    pub(super) fn ask(self, quote: Quote) {
        self.ask.get()(quote);
    }

    pub(super) fn look(self, shown: Vec<(SharedString, SharedString)>, at: usize) {
        self.look.get()(shown, at);
    }

    pub(super) fn go(self, going: Going) {
        self.go.get()(going);
    }

    pub(super) fn run(self, cmd: SharedString) {
        self.run.get()(cmd);
    }

    pub(super) fn read(self, words: SharedString) {
        self.read.get()(words);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Shape {
    Said,
    Automated,
    Background,
    BoardUpdate,
    Work,
    Answer,
    Error,
    Visual,
    Canvas,
    PluginCard,
    Role,
    Spawned,
    Compacted,
    Moved,
}

fn fallback_agent_error(raw: &str) -> AgentError {
    let trimmed = raw.trim().to_owned();
    AgentError {
        kind: AgentErrorKind::Other,
        title: tr_string("sessions.turn.error.request_failed"),
        badge: None,
        guidance: trimmed.clone(),
        host: None,
        summary: trimmed.clone(),
        detail: (!trimmed.is_empty()).then_some(trimmed),
        retryable: false,
    }
}

fn is_plain_system_said(said: &Said) -> bool {
    said.from.is_none()
        && said.about.is_empty()
        && said.files.is_empty()
        && said.pictures.is_empty()
        && said.mentions.is_empty()
}

fn is_background_notice(said: &Said) -> bool {
    background_notice(said).is_some()
}

fn background_notice(said: &Said) -> Option<BackgroundNotice> {
    is_plain_system_said(said).then(|| parse_background_notice(&said.text)).flatten()
}

/// Always-visible searchable title of a background wake card: `(title, is_plain_literal)`.
pub(super) fn background_searchable(said: &Said) -> Option<(SharedString, bool)> {
    let bg = background_notice(said)?;
    Some((bg.title, bg.kind == BackgroundKind::Command))
}

fn is_automated(said: &Said) -> bool {
    is_plain_system_said(said)
        && (parse_automated(&said.text).is_some() || parse_background_notice(&said.text).is_some())
}

/// Whether the person wrote `said` here, rather than another agent or Icebow itself.
pub fn said_by_person(said: &Said) -> bool {
    said.from.is_none() && !is_automated(said)
}

fn shape(block: &Block) -> Shape {
    match block {
        Block::Said(said) if is_board_update(said) => Shape::BoardUpdate,
        Block::Said(said) if is_background_notice(said) => Shape::Background,
        Block::Said(said) if is_automated(said) => Shape::Automated,
        Block::Said(_) => Shape::Said,
        Block::Work(_) => Shape::Work,
        Block::Answer(answer) if parse_executor_error(&answer.text).is_some() => Shape::Error,
        Block::Answer(_) => Shape::Answer,
        Block::Visual(_) => Shape::Visual,
        Block::Canvas(_) => Shape::Canvas,
        Block::PluginCard(_) => Shape::PluginCard,
        Block::Role(_) => Shape::Role,
        Block::Spawned(_) => Shape::Spawned,
        Block::Compacted(_) => Shape::Compacted,
        Block::Moved(_) => Shape::Moved,
    }
}

/// The pictures of a conversation in their order, by name and address: those sent with what was
/// said, those its agent looked at, and those words show.
fn pictures_in(blocks: &[Block]) -> Vec<(SharedString, SharedString)> {
    let seen = |picture: &Picture| (picture.name.clone(), picture.address.clone());
    let mut all = Vec::new();
    for block in blocks {
        match block {
            Block::Said(said) => {
                all.extend(
                    said.pictures
                        .iter()
                        .filter_map(|picture| Some((picture.name.clone(), picture.ready_address()?.clone()))),
                );
                all.extend(words::pictures_in(&said.text));
            }
            Block::Work(work) => {
                for entry in &work.entries {
                    match entry {
                        Entry::Picture(picture) => all.push(seen(picture)),
                        Entry::Note(words) => all.extend(words::pictures_in(words)),
                        _ => {}
                    }
                }
            }
            Block::Answer(answer) => all.extend(words::pictures_in(&answer.text)),
            Block::Visual(visual) => all.push(drawing::shot(visual)),
            Block::Canvas(_)
            | Block::PluginCard(_)
            | Block::Role(_)
            | Block::Spawned(_)
            | Block::Compacted(_)
            | Block::Moved(_) => {}
        }
    }
    all
}

/// A session's conversation: what was said, the work done, the answers. `on_read` opens a plan its
/// agent asked to have approved, kept where the person answered it. Its stretches of work show
/// their steps as the [`Unfolded`] provided over it keeps them, or else for as long as it is shown.
pub fn history(
    blocks: impl Fn() -> Rc<Vec<Block>> + Copy + 'static,
    sessions: Option<Naming>,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    on_go: impl Fn(Going) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
    on_read: impl Fn(SharedString) + Copy + 'static,
) -> impl IntoElement {
    let blocks: BlocksFn = stored(Rc::new(blocks));
    let on_look_rc: LookAllFn = Rc::new(move |shown, at| {
        let all = pictures_in(&untracked(move || blocks.get()()));
        let pressed = shown.get(at).map(|(_, address)| address.clone());
        match pressed.and_then(|pressed| all.iter().position(|(_, address)| *address == pressed)) {
            Some(at) => on_look(all, at),
            None => on_look(shown, at),
        }
    });
    let acts = TurnActions {
        ask: stored(Rc::new(on_ask)),
        look: stored(Rc::clone(&on_look_rc)),
        go: stored(Rc::new(on_go)),
        run: stored(Rc::new(on_run)),
        read: stored(Rc::new(on_read)),
    };
    history_inner(blocks, sessions, on_look_rc, acts)
}

fn history_inner(blocks: BlocksFn, sessions: Option<Naming>, on_look_rc: LookAllFn, acts: TurnActions) -> View {
    let blocks = move || blocks.get()();
    let on_ask = move |quote| acts.ask(quote);
    let on_look = move |shown, at| acts.look(shown, at);
    let on_go = move |going| acts.go(going);
    let on_run = move |cmd| acts.run(cmd);
    let now = every(MINUTES);
    let unfolded = use_context::<Unfolded>().unwrap_or_else(Unfolded::local);
    let chip_layout = ChipSurface::provide();
    words::provide(sessions, on_look_rc);
    provide_context(parts());
    let raised = Raised::provide();
    const INITIAL_WINDOW: usize = 24;
    const HYDRATE_STEP: usize = 24;
    const DEFAULT_WINDOW: usize = 120;
    const HYDRATE_FIRST_DELAY: Duration = Duration::from_millis(120);
    const HYDRATE_STEP_DELAY: Duration = Duration::from_millis(24);

    let target_limit = signal(DEFAULT_WINDOW);
    let rendered_limit = signal(INITIAL_WINDOW);
    let pane_active = crate::keybindings::PaneActive::current();
    let hydrate_owner = Owner::current();
    let hydrating = Rc::new(std::cell::Cell::new(false));
    let total_blocks = computed(move || blocks().len());
    let initial_total = Rc::new(std::cell::Cell::new(untracked(|| total_blocks.get())));
    effect({
        let initial_total = Rc::clone(&initial_total);
        move || {
            let len = total_blocks.get();
            if len < initial_total.get() {
                initial_total.set(len);
            }
        }
    });
    effect(move || {
        let total = total_blocks.get();
        let target = target_limit.get();
        let visible = pane_active.is_none_or(|gate| gate.get());
        if !visible || hydrating.get() {
            return;
        }
        let current = rendered_limit.get_untracked();
        if current >= target || current >= total {
            return;
        }
        hydrating.set(true);
        let flag = Rc::clone(&hydrating);
        struct ResetHydrating(Rc<std::cell::Cell<bool>>);
        impl Drop for ResetHydrating {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        hydrate_owner.run(|| {
            drop(spawn(async move {
                let _reset = ResetHydrating(flag);
                timer(HYDRATE_FIRST_DELAY).await;
                loop {
                    if pane_active.is_some_and(|gate| untracked(|| gate.try_get()) != Some(true)) {
                        break;
                    }
                    let Some(target_now) = untracked(|| target_limit.try_get()) else { break };
                    let Some(total_now) = untracked(|| total_blocks.try_get()) else { break };
                    let Some(cur) = untracked(|| rendered_limit.try_get()) else { break };
                    let goal = target_now.min(total_now);
                    if cur >= goal {
                        break;
                    }
                    let next = (cur + HYDRATE_STEP).min(goal);
                    if !rendered_limit.try_set(next) {
                        break;
                    }
                    if next >= goal {
                        break;
                    }
                    timer(HYDRATE_STEP_DELAY).await;
                }
            }));
        });
    });

    let gone_to = places::gone_to(blocks);
    // It may be among the earlier messages not shown yet.
    effect(move || {
        let Some(place) = gone_to() else { return };
        let needed = total_blocks.get().saturating_sub(place);
        if rendered_limit.get_untracked() < needed {
            batch(|| {
                target_limit.update(|limit| *limit = (*limit).max(needed));
                rendered_limit.set(needed);
            });
        }
    });

    // A background pane can pause hydration before the target is reached.
    let hidden_count = computed(move || total_blocks.get().saturating_sub(rendered_limit.get()));
    let show_earlier = move || {
        let next = rendered_limit.get_untracked().saturating_add(DEFAULT_WINDOW);
        batch(|| {
            target_limit.set(next);
            rendered_limit.set(next);
        });
    };
    let keyed = move || {
        let all = blocks();
        let skip = hidden_count.get().min(all.len());
        all[skip..]
            .iter()
            .enumerate()
            .map(|(offset, block)| ((skip + offset, shape(block)), block.clone()))
            .collect::<Vec<_>>()
    };
    let first_said = computed(move || blocks().iter().position(|block| matches!(block, Block::Said(_))));
    let block = move |block: ReadSignal<((usize, Shape), Block)>, _| {
        let said_of =
            move || block.with(|(_, block)| if let Block::Said(said) = block { Some(said.clone()) } else { None });
        let at = block.with_untracked(|((at, _), _)| *at);
        provide_context(places::Place(at));
        match block.with_untracked(|((_, shape), _)| *shape) {
            Shape::Said => {
                let animate_enter = at >= initial_total.get();
                let is_opening = move || first_said.get() == Some(at);
                let of = move || said_of().unwrap_or_default();
                let clean_words = move || {
                    let s = of();
                    if s.from.is_none() {
                        if is_opening() {
                            let cleaned = icebow_proto::clean_message_text(&s.text);
                            if cleaned.len() != s.text.len() {
                                return SharedString::from(cleaned.to_owned());
                            }
                        } else if let Some((_, body)) = icebow_proto::parse_plugin_message(&s.text) {
                            return SharedString::from(body.to_owned());
                        }
                    }
                    s.text
                };
                let shown = signal(false);
                let acts = said_acts(clean_words, move || of().at, move || of().back, now, shown, on_go);
                said(of, is_opening, animate_enter, on_ask, on_look, acts, shown).into_element()
            }
            Shape::Background => {
                let of = move || said_of().unwrap_or_default();
                let notice = move || {
                    let text = of().text;
                    parse_background_notice(&text).unwrap_or_else(|| BackgroundNotice::fallback(text))
                };
                let shown = signal(false);
                let acts = said_acts(move || of().text, move || of().at, move || of().back, now, shown, on_go);
                background_card(notice, on_ask, acts, shown).into_element()
            }
            Shape::Automated => {
                let of = move || said_of().unwrap_or_default();
                let notice = move || {
                    let text = of().text;
                    parse_automated(&text).unwrap_or_else(|| AutomatedNotice {
                        source: SharedString::from("Icebow"),
                        summary: text.clone(),
                        prompt: text,
                        ..AutomatedNotice::new(Tone::Live)
                    })
                };
                let shown = signal(false);
                let acts = said_acts(move || notice().prompt, move || of().at, move || of().back, now, shown, on_go);
                automated_card(notice, on_ask, acts, shown, None).into_element()
            }
            Shape::BoardUpdate => {
                let of = move || said_of().unwrap_or_default();
                let shown = signal(false);
                let acts = said_acts(move || of().text, move || of().at, move || of().back, now, shown, on_go);
                board_update_view(of, on_ask, acts, shown).into_element()
            }
            Shape::Answer => {
                let answer_of = move || {
                    block.with(|(_, block)| if let Block::Answer(answer) = block { Some(answer.clone()) } else { None })
                };
                let words = move || answer_of().map(|answer: Answer| answer.text).unwrap_or_default();
                let reply = move || answer_of().and_then(|answer| answer.reply);
                let shown = signal(false);
                let acts = when(move || reply().is_some(), move || reply_acts(reply, now, shown, on_go));
                let raised = Raised::provide();
                let body = view()
                    .group()
                    .gap_1()
                    .on_long_press(move || shown.update(|shown| *shown = !*shown))
                    .child(answer(words, on_ask, on_run))
                    .child(acts);
                swipe_to_quote(body, words, on_ask, "swipe-quote-answer")
                    .z_index(move || raised.z_index())
                    .into_element()
            }
            Shape::Error => {
                let answer_of = move || {
                    block.with(|(_, block)| if let Block::Answer(answer) = block { Some(answer.clone()) } else { None })
                };
                let err = move || {
                    let text = answer_of().map(|answer: Answer| answer.text).unwrap_or_default();
                    parse_executor_error(&text).unwrap_or_else(|| fallback_agent_error(&text))
                };
                let reply = move || answer_of().and_then(|answer| answer.reply);
                let shown = signal(false);
                let acts = view().child(when(move || reply().is_some(), move || reply_acts(reply, now, shown, on_go)));
                executor_error_card(err, acts, shown).into_element()
            }
            Shape::Visual => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Visual(visual) => visual.clone(),
                        _ => Visual { title: SharedString::default(), svg: SharedString::default() },
                    })
                };
                drawn(shown, on_look).into_element()
            }
            Shape::Canvas => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Canvas(card) => card.clone(),
                        _ => CanvasCard {
                            producer: SharedString::default(),
                            id: SharedString::default(),
                            title: SharedString::default(),
                            rev: 0,
                        },
                    })
                };
                if let Some(inline) = use_context::<InlineCanvasRenderer>() {
                    let fallback: Rc<dyn Fn() -> AnyElement> =
                        Rc::new(move || canvas_card(shown, on_go).into_element());
                    (inline.render)(Rc::new(shown), fallback)
                } else {
                    canvas_card(shown, on_go).into_element()
                }
            }
            Shape::PluginCard => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::PluginCard(card) => card.clone().said(),
                        _ => PluginCardData::default(),
                    })
                };
                plugin_card(shown, on_go).into_element()
            }
            Shape::Role => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Role(card) => card.clone(),
                        _ => RoleCard {
                            handle: SharedString::default(),
                            label: SharedString::default(),
                            agent: SharedString::default(),
                            child: SessionId(String::new()),
                            asked: SharedString::default(),
                            host: None,
                            computer: None,
                            sending: false,
                            read_only: true,
                            sending_since_ms: None,
                        },
                    })
                };
                let roles = use_context::<RoleCards>();
                let kept = stored(roles.clone());
                let has_roles = roles.is_some();
                let slow_sending = signal(false);
                effect(move || {
                    const SLOW_THRESHOLD_MS: u64 = 3_000;
                    let since = shown().sending_since_ms;
                    let Some(since_ms) = since else {
                        if slow_sending.get_untracked() {
                            slow_sending.set(false);
                        }
                        return;
                    };
                    let now_ms = nsh_core::time::unix_ms() as u64;
                    let elapsed = now_ms.saturating_sub(since_ms);
                    if elapsed >= SLOW_THRESHOLD_MS {
                        slow_sending.set(true);
                        return;
                    }
                    slow_sending.set(false);
                    let remaining = SLOW_THRESHOLD_MS - elapsed;
                    spawn(async move {
                        timer(Duration::from_millis(remaining)).await;
                        if untracked(|| shown().sending_since_ms == Some(since_ms)) {
                            let _ = slow_sending.try_set(true);
                        }
                    });
                });
                let notice = move || {
                    let card = shown();
                    let roles = kept.get();
                    let status = if card.sending {
                        None
                    } else {
                        roles.as_ref().and_then(|roles| (roles.status)(&card.child, card.host.as_ref()))
                    };
                    let reachable = match (&roles, card.host.as_ref()) {
                        (Some(roles), Some(host)) => (roles.reachable)(host),
                        _ => true,
                    };
                    let mut built = role_notice(&card, status.as_ref(), reachable, slow_sending.get());
                    // When the interactive permission switcher is shown on an online, bound role card,
                    // keep only the peer computer name in the static tag so Read-only isn't shown twice.
                    if has_roles && reachable && !card.sending {
                        built.tag = card
                            .computer
                            .as_deref()
                            .map(str::trim)
                            .filter(|c| !c.is_empty())
                            .map(|c| SharedString::from(c.to_owned()))
                            .unwrap_or_default();
                    }
                    built
                };
                let access_control = roles.clone().map(|roles_for_access| {
                    let roles_for_status = stored(roles_for_access.clone());
                    let roles_for_pick = stored(roles_for_access);
                    let reachable = move || {
                        let card = shown();
                        match card.host.as_ref() {
                            Some(host) => roles_for_status.with(|r| (r.reachable)(host)),
                            None => true,
                        }
                    };
                    let handle = move || shown().handle;
                    let is_read_only = move || {
                        let card = shown();
                        roles_for_status
                            .with(|r| (r.status)(&card.child, card.host.as_ref()))
                            .is_some_and(|s| s.read_only)
                    };
                    let access = move || {
                        if is_read_only() {
                            icebow_proto::SidecarAccess::ReadOnly
                        } else {
                            icebow_proto::SidecarAccess::Workspace
                        }
                    };
                    let computer = move || {
                        let card = shown();
                        card.host.as_ref()?;
                        card.computer
                            .as_deref()
                            .map(str::trim)
                            .filter(|c| !c.is_empty())
                            .map(|c| SharedString::from(c.to_owned()))
                    };
                    let can_retry = move || {
                        let card = shown();
                        roles_for_status
                            .with(|r| (r.status)(&card.child, card.host.as_ref()))
                            .is_some_and(|s| s.read_only && s.blocked)
                    };
                    let test_id = SharedString::from(format!("role-access-{}", untracked(shown).handle));
                    when(
                        move || reachable() && !shown().sending && is_read_only(),
                        move || {
                            crate::ui::SidecarAccessPicker {
                                handle,
                                access,
                                computer,
                                can_retry,
                                align: Align::End,
                                zone: crate::keybindings::NavZone::Session,
                                test_id: test_id.clone(),
                                on_pick: move |next, retry| {
                                    let card = untracked(shown);
                                    if !card.sending {
                                        roles_for_pick
                                            .with(|r| (r.set_access)(&card.child, card.host.as_ref(), next, retry));
                                    }
                                },
                            }
                            .build()
                        },
                    )
                    .into_element()
                });
                let open = roles.map(|roles| {
                    let open: Rc<dyn Fn()> = Rc::new(move || {
                        let card = untracked(shown);
                        if !card.sending {
                            (roles.open)(&card.child, card.host.as_ref());
                        }
                    });
                    open
                });
                automated_card_with(notice, on_ask, view(), signal(false), open, access_control).into_element()
            }
            Shape::Spawned => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Spawned(card) => card.clone(),
                        _ => SpawnedCard {
                            child: SessionId(String::new()),
                            computer: SharedString::default(),
                            here: true,
                            agent: SharedString::default(),
                            model: SharedString::default(),
                            effort: SharedString::default(),
                            swapped_from: SharedString::default(),
                            asked: SharedString::default(),
                        },
                    })
                };
                let started = use_context::<StartedCards>();
                let kept = stored(started.clone());
                let notice = move || {
                    let card = shown();
                    let status = kept.get().and_then(|started| (started.status)(&card));
                    spawned_notice(&card, status.as_ref())
                };
                let open = started.map(|started| {
                    let open: Rc<dyn Fn()> = Rc::new(move || (started.open)(&untracked(shown)));
                    open
                });
                automated_card(notice, on_ask, view(), signal(false), open).into_element()
            }
            Shape::Compacted => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Compacted(card) => card.clone(),
                        _ => CompactionCard::default(),
                    })
                };
                compaction_divider(shown, on_go).into_element()
            }
            Shape::Moved => {
                let says = move || {
                    block.with(|(_, block)| match block {
                        Block::Moved(to) => tr_args("app.moving.moved_to_name", &[("name", to)]),
                        _ => SharedString::default(),
                    })
                };
                moved_line(says, SharedString::default, None::<fn()>).into_element()
            }
            Shape::Work => {
                let shown = computed(move || {
                    block.with(|(_, block)| match block {
                        Block::Work(work) => work.clone(),
                        _ => Work {
                            entries: Vec::new(),
                            from_ms: 0,
                            to_ms: 0,
                            stands: Stands::Done,
                            busy: None,
                            busy_since_ms: None,
                            keep_open: false,
                            subagents_live: false,
                        },
                    })
                });
                let at = block.with_untracked(|((at, _), _)| *at);
                work(at, shown, unfolded, acts).into_element()
            }
        }
    };
    view()
        .z_index(move || raised.z_index())
        .gap_4()
        .on_layout(chip_layout)
        .child(when(
            move || hidden_count.get() > 0,
            move || {
                view().items_center().py_1().child(
                    button(Variant::Default, ButtonSize::Sm, move || {
                        let hidden = hidden_count.get();
                        let chunk = hidden.min(DEFAULT_WINDOW);
                        if hidden == 1 {
                            tr("sessions.turn.history.show_earlier_one")
                        } else if hidden <= DEFAULT_WINDOW {
                            tr_args("sessions.turn.history.show_earlier_many", &[("count", &hidden)])
                        } else {
                            tr_args(
                                "sessions.turn.history.show_earlier_chunk",
                                &[("chunk", &chunk), ("hidden", &hidden)],
                            )
                        }
                    })
                    .on_press(show_earlier)
                    .nav_focus_in_scope(10, 5, false, move || {
                        show_earlier();
                        true
                    }),
                )
            },
        ))
        .child(each(keyed, |keyed: &((usize, Shape), Block)| keyed.0, block))
}

/// How the agent's Markdown is drawn: its list numbers lined up, its bold, its links.
pub(super) fn parts() -> TextViewParts {
    TextViewParts::new()
        .part(TextViewPart::ListMarker, |s| s.tabular_nums())
        .part(TextViewPart::Strong, |s| s.font_weight(STRONG))
        .part(TextViewPart::Link, |s| {
            s.text_color(|| tokens::ink(Ink::Link)).text_decoration_color(|| tokens::ink(Ink::Link).opacity(0.45))
        })
}

/// Card-proportioned Markdown styles for [`brief_text`] so headings, inline code, and rules stay
/// balanced inside compact surfaces (Board posts, Task details, subagent briefs) rather than
/// rendering at full-document heading scale.
fn brief_styles(step: Type) -> TextViewStyles {
    let base = step.size();
    let heading = |size: f32, line: f32, tracking: f32, weight: FontWeight, top: f32| {
        Some(
            Style::from(
                StyleRefinement::default()
                    .text_size(px(size))
                    .line_height(px((size * line).round()))
                    .letter_spacing(px(tracking))
                    .font_weight(weight)
                    .mt(px(top)),
            )
            .into(),
        )
    };
    let h1 = heading(base + 1.0, 1.38, -0.15, FontWeight::SEMIBOLD, 2.0);
    let sub = (base - 0.5).max(12.0);
    let h2 = heading(sub, 1.4, -0.1, FontWeight::SEMIBOLD, 6.0);
    let h3 = heading(sub, 1.45, 0.0, STRONG, 4.0);
    let code_size = (base - 1.5).max(10.5);
    TextViewStyles {
        heading1: h1,
        heading2: h2,
        heading3: h3.clone(),
        heading4: h3.clone(),
        heading5: h3.clone(),
        heading6: h3,
        code: Some(
            Style::from(
                StyleRefinement::default().text_size(px(code_size)).bg(theme().muted.opacity(0.88)).rounded(px(4.0)),
            )
            .into(),
        ),
        list_marker: Some(Style::from(StyleRefinement::default().text_color(theme().muted_foreground)).into()),
        rule: Some(Style::from(StyleRefinement::default().my_1p5().border_color(theme().border.opacity(0.75))).into()),
        ..TextViewStyles::default()
    }
}

/// A brief, report or post set small inside a card, read as Markdown with the line breaks its
/// writer made.
pub fn brief_text(words: impl Fn() -> SharedString + 'static, step: Type) -> TextViewElement {
    provide_context(parts());
    style_brief(
        prose::numbered_code_blocks(words::reading(
            text_view(),
            words,
            MarkdownOptions { preserve_line_breaks: true, ..MarkdownOptions::default() },
            Vec::new(),
            Fill::Page,
        )),
        step,
    )
}

/// Like [`brief_text`], also rendering known Team Board `@mentions` as inline chips while keeping
/// session/file chips, inline pictures, and Find highlights intact.
pub fn brief_text_with_mentions(
    words: impl Fn() -> SharedString + 'static,
    known_handles: impl Fn() -> Vec<String> + 'static,
    step: Type,
) -> TextViewElement {
    provide_context(parts());
    style_brief(
        prose::numbered_code_blocks(words::reading_with_board_mentions(
            text_view(),
            words,
            MarkdownOptions { preserve_line_breaks: true, ..MarkdownOptions::default() },
            Vec::new(),
            Fill::Page,
            known_handles,
        )),
        step,
    )
}

fn style_brief(shown: TextViewElement, step: Type) -> TextViewElement {
    shown
        .styles(move || brief_styles(step))
        .selectable(true)
        .gap_1p5()
        .text_size(px(step.size()))
        .line_height(px((step.size() * 1.54).round()))
        .text_color(crate::ui::paint::FOREGROUND)
}

/// The agent's words to read on their own, as the plan it asks to carry out: drawn as its answers
/// are, and quoted as they are.
pub fn reading(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> View {
    provide_context(parts());
    answer(words, on_ask, on_run)
}

/// A document (such as an agent artifact or linked markdown file) to read on its own, with its
/// embedded pictures set apart and opened by `on_look` when pressed.
pub fn reading_document(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + 'static,
) -> View {
    words::provide(None, Rc::new(on_look));
    reading(words, on_ask, on_run)
}

/// An untrusted Markdown document (such as a GitHub issue or pull request) to read on its own:
/// enforces an HTTP(S) allowlist on every parsed Markdown/HTML image node before rendering.
pub fn reading_http_document(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + 'static,
) -> View {
    words::provide_http_images_only(Rc::new(on_look));
    reading(words, on_ask, on_run)
}

fn answer(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> View {
    let words = Rc::new(words);
    let shown = told(
        {
            let words = words.clone();
            move || words()
        },
        on_run,
    )
    .gap_2p5();
    quotable(shown, move || words(), on_ask)
}

#[cfg(test)]
mod tests {
    use icebow_proto::StepStatus;

    use super::work::{Line, Look, tests::work};
    use super::*;

    #[test]
    fn executor_error_answers_and_notes_route_to_error_shape_and_look() {
        let raw = "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse\": Service Unavailable";
        assert_eq!(shape(&Block::Answer(Answer { text: raw.into(), reply: None })), Shape::Error);
        assert_eq!(shape(&Block::Answer(Answer { text: "All tests passed.".into(), reply: None })), Shape::Answer);
        assert_eq!(Line::Entry(Box::new(Entry::Note(raw.into()))).look(), Look::Error);
        assert_eq!(Line::Entry(Box::new(Entry::Note("Compiling now.".into()))).look(), Look::Words);
    }

    #[test]
    fn paused_history_can_reveal_every_omitted_message() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn HistoryBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                crate::keybindings::PaneActive::provide(computed(|| false));
                let blocks = stored(Rc::new(
                    (0..25)
                        .map(|i| Block::Said(Said { text: format!("Prompt {i}").into(), ..Said::default() }))
                        .collect::<Vec<_>>(),
                ));
                history(move || blocks.get(), None, |_| {}, |_, _| {}, |_| {}, |_| {}, |_| {})
            })
        }

        let mut app = Headless::start(EngineConfig::new(Root::of::<HistoryBench>())).map_err(|e| e.to_string())?;
        app.wait_for("text:Show 1 earlier item")?;
        app.press("text:Show 1 earlier item")?;
        app.wait_for("text:Prompt 0")?;
        assert_eq!(app.screen().count("text:/earlier item/")?, 0);
        Ok(())
    }

    #[test]
    fn steps_rail_runs_unbroken_through_the_last_row() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;
        #[component]
        fn RailBench() -> impl IntoElement {
            let blocks = signal(Rc::new(vec![Block::Work(work(Stands::Done, 1000, 72000, 3))]));
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().w(px(360.0)).child(history(
                    move || blocks.get(),
                    None,
                    |_| {},
                    |_, _| {},
                    |_| {},
                    |_| {},
                    |_| {},
                ))
            })
        }
        let mut app = Headless::start(EngineConfig::new(Root::of::<RailBench>())).map_err(|e| e.to_string())?;
        app.wait_for("label:/Show the steps/")?;
        app.press("label:/Show the steps/")?;
        app.wait_for("text:Step 2")?;
        let mut rails: Vec<_> = app
            .screen()
            .layout_nodes()
            .into_iter()
            .filter(|node| node.test_id.as_deref() == Some("step-rail"))
            .map(|node| node.bounds)
            .collect();
        rails.sort_by(|a, b| a.origin.y.0.total_cmp(&b.origin.y.0));
        assert_eq!(rails.len(), 3);
        for pair in rails.windows(2) {
            let bottom = pair[0].origin.y.0 + pair[0].size.height.0;
            assert!(
                (bottom - pair[1].origin.y.0).abs() < 0.5,
                "rail breaks between rows: {bottom} vs {}",
                pair[1].origin.y.0
            );
        }
        let nodes = app.screen().layout_nodes();
        let last_rail = nodes
            .iter()
            .filter(|node| node.test_id.as_deref() == Some("step-rail"))
            .max_by(|a, b| a.bounds.origin.y.0.total_cmp(&b.bounds.origin.y.0))
            .ok_or("no last rail")?;
        let last_row =
            nodes.iter().find(|node| node.id == last_rail.parent).map(|node| node.bounds).ok_or("no last row")?;
        let row_end = last_row.origin.y.0 + last_row.size.height.0;
        let end = rails[2].origin.y.0 + rails[2].size.height.0;
        assert!((end - row_end).abs() < 0.5, "rail ends at {end}, last row ends at {row_end}");
        Ok(())
    }

    #[test]
    fn collapsed_work_reports_failures_and_expands_to_command_details() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;
        #[component]
        fn FailedWorkBench() -> impl IntoElement {
            let mut group = work(Stands::Done, 1000, 72000, 0);
            group.entries.push(Entry::Step {
                text: "Run sed -n '12,30p' src/settings.rs".into(),
                times: 1,
                detail: Some(std::sync::Arc::new(icebow_proto::StepDetail {
                    command: Some("sed -n '12,30p' src/settings.rs".into()),
                    output: Some("missing file".into()),
                    status: StepStatus::Failed,
                    exit_code: Some(2),
                    ..Default::default()
                })),
            });
            group.entries.push(Entry::Note("Checking the settings path.".into()));
            let blocks = signal(Rc::new(vec![Block::Work(group)]));
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().w(px(360.0)).child(history(
                    move || blocks.get(),
                    None,
                    |_| {},
                    |_, _| {},
                    |_| {},
                    |_| {},
                    |_| {},
                ))
            })
        }
        let mut app = Headless::start(EngineConfig::new(Root::of::<FailedWorkBench>())).map_err(|e| e.to_string())?;
        app.wait_for("text:1 failed")?;
        app.wait_for("text:/Checking the settings path/")?;
        assert_eq!(app.screen().count("text:/Read settings/")?, 0);
        app.press("label:/1 failed.*Show the steps/")?;
        app.wait_for("text:Read settings.rs · lines 12–30")?;
        app.press("label:/Read settings.*Show details/")?;
        app.wait_for("text:/sed -n/")?;
        app.wait_for("text:/missing file/")?;
        app.press("label:/1 failed.*Hide the steps/")?;
        app.wait_for("label:/1 failed.*Show the steps/")?;
        assert_eq!(app.screen().count("text:/missing file/")?, 0);
        Ok(())
    }

    #[test]
    fn mid_turn_message_keeps_previous_steps_expanded_and_subagents_running_in_ui() -> Result<(), String> {
        use icebow_proto::StepDetail;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        fn make_blocks(status: StepStatus, subagents_live: bool, keep_open: bool) -> Rc<Vec<Block>> {
            let sub_entry = |id: &str, role: &str| Entry::Step {
                text: SharedString::from(format!("Subagent \u{00b7} {role}")),
                times: 1,
                detail: Some(std::sync::Arc::new(StepDetail {
                    id: id.into(),
                    status,
                    subagent: Some(Box::new(icebow_proto::StepSubagent {
                        role: role.into(),
                        kind: Some("research".into()),
                        ..icebow_proto::StepSubagent::default()
                    })),
                    ..StepDetail::default()
                })),
            };
            Rc::new(vec![
                Block::Said(Said { text: "Fix icebowd crash".into(), ..Said::default() }),
                Block::Work(Work {
                    entries: vec![
                        sub_entry("sub_1", "Icebowd Deadlock Auditor"),
                        sub_entry("sub_2", "Startup Recovery Auditor"),
                        Entry::Step {
                            text: "Read store/mod.rs".into(),
                            times: 1,
                            detail: Some(std::sync::Arc::new(StepDetail {
                                file: Some(icebow_proto::StepFile { path: "store/mod.rs".into(), lines: None }),
                                ..StepDetail::default()
                            })),
                        },
                        Entry::Note("I'll report the root cause once the audit completes.".into()),
                    ],
                    from_ms: 1_000,
                    to_ms: 5_000,
                    stands: Stands::Done,
                    busy: None,
                    busy_since_ms: None,
                    keep_open,
                    subagents_live,
                }),
                Block::Said(Said { text: "w1413 found a deadlock".into(), ..Said::default() }),
                Block::Work(Work {
                    entries: Vec::new(),
                    from_ms: 5_000,
                    to_ms: 0,
                    stands: Stands::Live,
                    busy: Some("Working\u{2026}".into()),
                    busy_since_ms: None,
                    keep_open: true,
                    subagents_live: true,
                }),
            ])
        }

        #[component]
        fn SteeredTurnBench() -> impl IntoElement {
            let blocks = signal(make_blocks(StepStatus::Running, true, true));
            let finish = move || blocks.set(make_blocks(StepStatus::Done, true, true));
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .w(px(720.0))
                    .p_4()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("finish-subagents")
                            .on_press(finish)
                            .child(label(|| SharedString::from("Finish"), Type::Meta)),
                    )
                    .child(history(move || blocks.get(), None, |_| {}, |_, _| {}, |_| {}, |_| {}, |_| {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<SteeredTurnBench>());
        config.viewport = nsh_core::Size::new(Points(900.0), Points(900.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        // Previous steps stay visible (not collapsed) and both subagents remain Running.
        app.wait_for("text:store/mod.rs")?;
        app.wait_for("text:2 running")?;
        app.wait_for("text:Icebowd Deadlock Auditor")?;
        app.wait_for("text:Startup Recovery Auditor")?;
        assert_eq!(app.screen().count("label:/Auditor, Running/")?, 2);

        // Once the subagents finish, the cluster flips cleanly to 2 done.
        app.press("id:finish-subagents")?;
        app.wait_for("text:2 done")?;
        assert_eq!(app.screen().count("label:/Auditor, Running/")?, 0);
        assert_eq!(app.screen().count("label:/Auditor, Done/")?, 2);
        Ok(())
    }

    #[test]
    fn waiting_busy_row_says_waiting_on_and_expands_independently_of_shown_step() -> Result<(), String> {
        use icebow_proto::{StepDetail, StepKind};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        fn running_step() -> Entry {
            Entry::Step {
                text: "Run settings UI headless tests".into(),
                times: 1,
                detail: Some(std::sync::Arc::new(StepDetail {
                    id: "call_339".into(),
                    kind: Some(StepKind::Command),
                    status: StepStatus::Running,
                    command: Some("cargo test --lib ui::settings::tests".into()),
                    ..StepDetail::default()
                })),
            }
        }

        fn checked_step() -> Entry {
            Entry::Step {
                text: "Check iOS library build".into(),
                times: 1,
                detail: Some(std::sync::Arc::new(StepDetail {
                    started_ms: Some(1_000),
                    finished_ms: Some(63_000),
                    ..StepDetail::default()
                })),
            }
        }

        fn blocks_before_note() -> Rc<Vec<Block>> {
            Rc::new(vec![
                Block::Said(Said { text: "Run the settings tests".into(), ..Said::default() }),
                Block::Work(Work {
                    entries: vec![checked_step(), running_step()],
                    from_ms: 1_000,
                    to_ms: 0,
                    stands: Stands::Live,
                    busy: None,
                    busy_since_ms: None,
                    keep_open: true,
                    subagents_live: true,
                }),
            ])
        }

        fn blocks_with_note() -> Rc<Vec<Block>> {
            Rc::new(vec![
                Block::Said(Said { text: "Run the settings tests".into(), ..Said::default() }),
                Block::Work(Work {
                    entries: vec![
                        checked_step(),
                        running_step(),
                        Entry::Note("Waiting for the targeted ui::settings::tests headless run to finish now.".into()),
                    ],
                    from_ms: 1_000,
                    to_ms: 0,
                    stands: Stands::Live,
                    busy: Some("Run settings UI headless tests".into()),
                    busy_since_ms: None,
                    keep_open: true,
                    subagents_live: true,
                }),
            ])
        }

        #[component]
        fn WaitingRowBench() -> impl IntoElement {
            let blocks = signal(blocks_before_note());
            let add_note = move || blocks.set(blocks_with_note());
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .w(px(720.0))
                    .p_4()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("emit-note")
                            .on_press(add_note)
                            .child(label(|| SharedString::from("Emit note"), Type::Meta)),
                    )
                    .child(history(move || blocks.get(), None, |_| {}, |_, _| {}, |_| {}, |_| {}, |_| {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<WaitingRowBench>());
        config.viewport = nsh_core::Size::new(Points(900.0), Points(900.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        // Initially the running command is only in `going()`. Expand it there.
        app.wait_for("text:Run settings UI headless tests")?;
        assert_eq!(app.screen().count("text:$ cargo test --lib ui::settings::tests")?, 0);
        app.press("text:Run settings UI headless tests")?;
        app.wait_for("text:$ cargo test --lib ui::settings::tests")?;
        assert_eq!(app.screen().count("text:$ cargo test --lib ui::settings::tests")?, 1);

        // A finished step tells the time it took itself.
        assert_eq!(app.screen().count("text:1m 2s")?, 1);

        // Mid-turn prose arrives and `busy` points back to the still-running step:
        // the step row above the prose stays expanded while the bottom "Waiting on …" row starts collapsed.
        app.press("id:emit-note")?;
        app.wait_for("text:Waiting on Run settings UI headless tests")?;
        assert_eq!(app.screen().count("text:$ cargo test --lib ui::settings::tests")?, 1);

        // Expanding the bottom "Waiting on …" row opens its own drawer independently.
        app.press("text:Waiting on Run settings UI headless tests")?;
        assert_eq!(app.screen().count("text:$ cargo test --lib ui::settings::tests")?, 2);

        // Pressing it again collapses only the bottom drawer, leaving the earlier step drawer open.
        app.press("text:Waiting on Run settings UI headless tests")?;
        assert_eq!(app.screen().count("text:$ cargo test --lib ui::settings::tests")?, 1);
        Ok(())
    }

    #[test]
    fn optimistic_sending_said_renders_placeholders_immediately_and_settles_in_place() -> Result<(), String> {
        use crate::timeline::{PictureLoad, SentFile, SentPicture};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        fn optimistic_blocks() -> Rc<Vec<Block>> {
            Rc::new(vec![
                Block::Said(Said { text: "Initial turn".into(), ..Said::default() }),
                Block::Said(Said {
                    text: "Here is the screenshot".into(),
                    pictures: vec![SentPicture {
                        name: "Pasted image.png".into(),
                        load: PictureLoad::Uploading { local: SharedString::default(), uploading: true },
                    }],
                    files: vec![SentFile::Uploading {
                        name: "report.pdf".into(),
                        bytes: Some(4096),
                        is_dir: false,
                        uploading: true,
                    }],
                    sending: true,
                    ..Said::default()
                }),
            ])
        }

        fn confirmed_blocks() -> Rc<Vec<Block>> {
            Rc::new(vec![
                Block::Said(Said { text: "Initial turn".into(), ..Said::default() }),
                Block::Said(Said {
                    text: "Here is the screenshot".into(),
                    pictures: vec![SentPicture {
                        name: "Pasted image.png".into(),
                        load: PictureLoad::Ready("http://localhost/shot.png".into()),
                    }],
                    files: vec![SentFile::Ready(icebow_proto::HandedFile {
                        name: "report.pdf".into(),
                        bytes: 4096,
                        at: "a1".into(),
                        place: String::new(),
                    })],
                    sending: false,
                    ..Said::default()
                }),
            ])
        }

        #[component]
        fn OptimisticSaidBench() -> impl IntoElement {
            let blocks = signal(optimistic_blocks());
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .w(px(720.0))
                    .p_4()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("confirm-send")
                            .on_press(move || blocks.set(confirmed_blocks()))
                            .child(label(|| SharedString::from("Confirm"), Type::Meta)),
                    )
                    .child(history(move || blocks.get(), None, |_| {}, |_, _| {}, |_| {}, |_| {}, |_| {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<OptimisticSaidBench>());
        config.environment.os = nsh_core::platform::Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(900.0), Points(600.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("text:Here is the screenshot")?;
        app.wait_for("id:said-sending")?;
        app.wait_for("label:Uploading Pasted image.png")?;
        app.wait_for("text:report.pdf")?;

        app.press("id:confirm-send")?;
        app.wait_for("label:Look at Pasted image.png")?;
        assert_eq!(app.screen().count("id:said-sending")?, 0);
        Ok(())
    }
}
