//! Adaptive Team Board update cards for the session timeline.
//!
//! When the Team Board for the same team is visible side-by-side in a docked Stage AND still holds
//! the referenced post (`board_beside(seq) == true`), a Team Board delivery renders as a quiet,
//! single-line Board Bridge that cross-highlights and jumps to the post on the Board — eliminating
//! side-by-side message duplication. When the Board is closed, in a mobile sheet, on a child
//! session inside Stage, or when an older post has aged past the Board's 100-post window, the same
//! update renders as a clean left-aligned Board Card with structured author attribution, shared
//! Markdown reading (inline `@mention` chips, session/file chips, Find highlights), and one-tap
//! `Open Board`.

use std::rc::Rc;

use icebow_proto::{Quote, parse_board_mentions};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::super::{BOARD_BUILTIN_HANDLES, brief_text_with_mentions, prose::quotable};
use crate::{
    i18n::{tr, tr_args, tr_args_string},
    timeline::Said,
    ui::{
        button::{NavFocusable, Size, focus_ring, sized_button},
        icons::{Icon, icon, icon_of},
        motion, room,
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

/// How Team Board update cards in a session timeline talk to the companion Team Board surface.
#[derive(Clone)]
pub struct TeamBoardCards {
    /// True while this team's Board tab is visible side-by-side in a docked Stage AND still
    /// contains the referenced board post `seq` (older evicted posts fall back to a full card).
    pub board_beside: Rc<dyn Fn(Option<u64>) -> bool>,
    /// Opens the Team panel on the Board tab and reveals/flashes post `seq`.
    pub open_post: Rc<dyn Fn(u64)>,
    /// Board post sequence currently hovered on either pane for this team.
    pub hovered_post: Rc<dyn Fn() -> Option<u64>>,
    /// Updates cross-pane hover state for a board post sequence.
    pub set_hovered_post: Rc<dyn Fn(Option<u64>)>,
    /// Board post sequence currently flashed after jumping for this team.
    pub flashed_post: Rc<dyn Fn() -> Option<u64>>,
    /// Lowercase handles referring to the currently viewed session (`["root", "<id>"]` on root,
    /// `["<id>"]` on a child member), used to strip redundant leading self-mentions from previews.
    pub self_handles: Rc<dyn Fn() -> Vec<String>>,
    /// Known team handles (`all`, `root`, `parent`, root id, member ids) highlighted as inline
    /// `@mention` chips in standalone Board cards.
    pub known_handles: Rc<dyn Fn() -> Vec<String>>,
}

/// Who wrote one entry inside a `[Team Board Update]` delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BoardAuthor {
    User,
    System,
    Member { id: SharedString, title: SharedString },
}

impl BoardAuthor {
    fn display_name(&self) -> SharedString {
        match self {
            Self::User => tr("app.sessions_team.you"),
            Self::System => tr("app.sessions_team.host"),
            Self::Member { id, title } => {
                let title = title.trim();
                if title.is_empty() {
                    SharedString::from(format!("@{id}"))
                } else {
                    SharedString::from(title.to_owned())
                }
            }
        }
    }

    fn member_handle(&self) -> Option<SharedString> {
        match self {
            Self::Member { id, title } if !title.trim().is_empty() => Some(SharedString::from(format!("@{id}"))),
            _ => None,
        }
    }
}

/// One parsed post inside a `[Team Board Update]` prompt delivered to a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BoardEntry {
    pub seq: Option<u64>,
    pub author: BoardAuthor,
    pub body: SharedString,
    pub mentions: Vec<String>,
}

/// Structured representation of a Team Board wake delivered as an `Item::Said`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BoardUpdate {
    pub entries: Vec<BoardEntry>,
}

impl BoardUpdate {
    fn latest(&self) -> &BoardEntry {
        self.entries.last().expect("BoardUpdate always has at least one entry")
    }

    fn latest_seq(&self) -> Option<u64> {
        self.entries.iter().rev().find_map(|entry| entry.seq)
    }

    fn seq_label(&self) -> SharedString {
        let first = self.entries.first().and_then(|entry| entry.seq);
        let last = self.latest_seq();
        match (first, last) {
            (Some(a), Some(b)) if a != b => SharedString::from(format!("#{a}\u{2013}#{b}")),
            (Some(a), _) | (_, Some(a)) => SharedString::from(format!("#{a}")),
            (None, None) => SharedString::default(),
        }
    }

    fn is_system(&self) -> bool {
        self.entries.iter().all(|entry| matches!(entry.author, BoardAuthor::System))
    }

    fn is_user_only(&self) -> bool {
        self.entries.iter().all(|entry| matches!(entry.author, BoardAuthor::User))
    }

    fn mentions_all(&self) -> bool {
        self.entries.iter().any(|entry| entry.mentions.iter().any(|m| m == "all"))
    }
}

/// Whether `said` is a Team Board delivery rather than a regular direct chat or inter-session prompt.
pub(in crate::ui::session::turn) fn is_board_update(said: &Said) -> bool {
    let from_board = said.from.as_deref().is_some_and(|from| from.starts_with("Team Board"));
    let has_header = said.text.trim_start().starts_with("[Team Board Update]");
    from_board || (said.from.is_some() && has_header)
}

/// Parses a `#<seq> <author>:` section header generated by `icebowd::host::sessions::sidecars::team::board`.
fn parse_entry_header(line: &str) -> Option<(u64, BoardAuthor)> {
    let rest = line.strip_prefix('#')?;
    let colon = rest.strip_suffix(':')?;
    let (seq_str, author_raw) = colon.split_once(' ')?;
    if seq_str.is_empty() || !seq_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seq = seq_str.parse::<u64>().ok()?;
    let author = parse_author(author_raw.trim())?;
    Some((seq, author))
}

fn parse_author(raw: &str) -> Option<BoardAuthor> {
    if raw == "You (user)" || raw == "You" {
        return Some(BoardAuthor::User);
    }
    if raw == "System" {
        return Some(BoardAuthor::System);
    }
    let after_at = raw.strip_prefix('@')?;
    if let Some((id, rest)) = after_at.split_once(" (") {
        let title = rest.strip_suffix(')')?;
        if valid_handle(id) {
            return Some(BoardAuthor::Member {
                id: SharedString::from(id.to_owned()),
                title: SharedString::from(title.trim().to_owned()),
            });
        }
        return None;
    }
    if valid_handle(after_at) {
        return Some(BoardAuthor::Member {
            id: SharedString::from(after_at.to_owned()),
            title: SharedString::default(),
        });
    }
    None
}

fn valid_handle(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn parse_from_fallback_author(from: Option<&str>) -> BoardAuthor {
    let Some(from) = from else { return BoardAuthor::System };
    let Some(inner) = from.strip_prefix("Team Board (").and_then(|s| s.strip_suffix(')')) else {
        return BoardAuthor::System;
    };
    let first = inner.split(", ").next().unwrap_or(inner).trim();
    parse_author(first).unwrap_or(BoardAuthor::User)
}

/// Parses a `[Team Board Update]` prompt (or fallback `from: Some("Team Board ...")`) into
/// structured entries so the timeline never exposes raw LLM wire headers.
///
/// The daemon delivers unread posts strictly in ascending `seq` order, so a candidate
/// `#<seq> <author>:` line inside a post body is only treated as a new post boundary when `seq`
/// strictly increases over the previous entry — keeping quoted earlier posts intact inside the
/// quoting post.
pub(super) fn parse_board_update(text: &str, from: Option<&str>) -> Option<BoardUpdate> {
    let trimmed = text.trim();
    if let Some(after_header) = trimmed.strip_prefix("[Team Board Update]") {
        let lines: Vec<&str> = after_header.lines().collect();
        let mut entries: Vec<BoardEntry> = Vec::new();
        let mut current: Option<(u64, BoardAuthor, Vec<&str>)> = None;
        let mut saw_blank = true;

        for line in lines {
            let is_blank = line.trim().is_empty();
            if saw_blank
                && let Some((seq, author)) = parse_entry_header(line.trim())
                && current.as_ref().is_none_or(|(prev_seq, _, _)| seq > *prev_seq)
            {
                if let Some((prev_seq, prev_author, prev_lines)) = current.take() {
                    let body = prev_lines.join("\n").trim().to_owned();
                    let mentions = parse_board_mentions(&body);
                    entries.push(BoardEntry {
                        seq: Some(prev_seq),
                        author: prev_author,
                        body: SharedString::from(body),
                        mentions,
                    });
                }
                current = Some((seq, author, Vec::new()));
                saw_blank = false;
                continue;
            }
            if let Some((_, _, ref mut body_lines)) = current {
                body_lines.push(line);
            }
            saw_blank = is_blank;
        }
        if let Some((prev_seq, prev_author, prev_lines)) = current {
            let body = prev_lines.join("\n").trim().to_owned();
            let mentions = parse_board_mentions(&body);
            entries.push(BoardEntry {
                seq: Some(prev_seq),
                author: prev_author,
                body: SharedString::from(body),
                mentions,
            });
        }
        if !entries.is_empty() {
            return Some(BoardUpdate { entries });
        }
    }

    if from.is_some_and(|from| from.starts_with("Team Board")) {
        let body = trimmed.strip_prefix("[Team Board Update]").unwrap_or(trimmed).trim().to_owned();
        let mentions = parse_board_mentions(&body);
        return Some(BoardUpdate {
            entries: vec![BoardEntry {
                seq: None,
                author: parse_from_fallback_author(from),
                body: SharedString::from(body),
                mentions,
            }],
        });
    }

    None
}

/// Strips a redundant leading `@handle` (including optional addressing punctuation such as
/// `@root:` or `@root,`) when it addresses the session already being viewed, while preserving
/// `@all` and bodies that would otherwise become empty.
pub(crate) fn strip_leading_self_mention<'a>(body: &'a str, self_handles: &[String]) -> &'a str {
    let trimmed = body.trim();
    let Some(after_at) = trimmed.strip_prefix('@') else {
        return trimmed;
    };
    let end = after_at.bytes().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')).count();
    if end == 0 {
        return trimmed;
    }
    let handle = &after_at[..end];
    if handle.eq_ignore_ascii_case("all") {
        return trimmed;
    }
    let is_self = self_handles.iter().any(|mine| mine.eq_ignore_ascii_case(handle));
    if !is_self {
        return trimmed;
    }
    let rest = &after_at[end..];
    let rest = rest.strip_prefix(':').or_else(|| rest.strip_prefix(',')).unwrap_or(rest);
    if !rest.starts_with(char::is_whitespace) {
        return trimmed;
    }
    let rest = rest.trim_start();
    if rest.is_empty() { trimmed } else { rest }
}

/// Single-line preview of a board entry: strips redundant leading self-mentions and folds lone
/// `Finished:` / `Failed:` report headings into the substantive line beneath them.
fn preview_line(body: &str, self_handles: &[String]) -> SharedString {
    let cleaned = strip_leading_self_mention(body, self_handles);
    let mut lines = cleaned.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some(first) = lines.next() else {
        return SharedString::default();
    };
    if matches!(first, "Finished:" | "Failed:")
        && let Some(second) = lines.next()
    {
        return SharedString::from(format!("{first} {}", strip_md_inline(second)));
    }
    SharedString::from(strip_md_inline(first))
}

fn strip_md_inline(line: &str) -> String {
    line.trim_start_matches(['#', '>', '-', '*', ' ']).replace("**", "").replace('`', "")
}

fn scope_pill(label_text: impl IntoReactive<SharedString>, live: bool) -> View {
    view()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.5))
        .rounded_full()
        .bg(move || if live { tokens::ink(Ink::LiveWash) } else { theme().muted })
        .child(
            label(label_text, Type::Micro)
                .font_weight(if live { STRONG } else { FontWeight::MEDIUM })
                .text_color(move || if live { tokens::ink(Ink::Live) } else { theme().muted_foreground }),
        )
}

fn open_board_button(open: Rc<dyn Fn()>, spoken: impl Fn() -> SharedString + 'static) -> impl IntoElement {
    let scale = motion::press_scale(false);
    let open_nav = Rc::clone(&open);
    sized_button(Size::Xs)
        .border_1()
        .pr_2()
        .bg(crate::ui::paint::CARD)
        .border_color(crate::ui::paint::BORDER)
        .text_color(crate::ui::paint::FOREGROUND)
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale))
        .focus_visible(focus_ring)
        .test_id("board-update-open")
        .accessibility_label(move || Some(spoken()))
        .on_press(move || open())
        .nav_focus_in_scope(10, 20, false, move || {
            open_nav();
            true
        })
        .child(label(tr("app.sessions_team.open_board"), Type::Meta).font_weight(FontWeight::MEDIUM).number_of_lines(1))
        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronRight, 12.0)))
}

/// Adaptive Team Board update view for the session timeline:
/// - **Board open beside chat (and still holding the post)**: 1-line Board Bridge
///   (`Board #18 · You · ... Jump ↗`) with hover and click cross-highlighting to the Board post.
/// - **Board closed (solo / mobile / Stage child) or post aged past 100-post window**: clean
///   left-aligned Board Card with structured author attribution, shared Markdown reading, and an
///   `Open Board ›` action.
pub(in crate::ui::session::turn) fn board_update_view(
    of: impl Fn() -> Said + Copy + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    acts: View,
    shown: Signal<bool>,
) -> impl IntoElement {
    let cards = stored(use_context::<TeamBoardCards>());
    let parsed = computed(move || {
        let said = of();
        parse_board_update(&said.text, said.from.as_deref()).unwrap_or_else(|| BoardUpdate {
            entries: vec![BoardEntry {
                seq: None,
                author: parse_from_fallback_author(said.from.as_deref()),
                body: said.text,
                mentions: Vec::new(),
            }],
        })
    });
    let latest_seq = move || parsed.with(BoardUpdate::latest_seq);
    let board_beside = computed(move || {
        let seq = latest_seq();
        cards.with(|c| c.as_ref().is_some_and(|c| (c.board_beside)(seq)))
    });
    let self_handles = move || cards.with(|c| c.as_ref().map_or_else(Vec::new, |c| (c.self_handles)()));
    let known_handles = move || {
        let mut all = cards.with(|c| c.as_ref().map_or_else(Vec::new, |c| (c.known_handles)()));
        for builtin in BOARD_BUILTIN_HANDLES {
            if !all.iter().any(|h| h.eq_ignore_ascii_case(builtin)) {
                all.push(builtin.to_owned());
            }
        }
        all
    };
    let is_hovered = move || {
        let Some(seq) = latest_seq() else { return false };
        cards.with(|c| c.as_ref().and_then(|c| (c.hovered_post)())) == Some(seq)
    };
    let is_flashed = move || {
        let Some(seq) = latest_seq() else { return false };
        cards.with(|c| c.as_ref().and_then(|c| (c.flashed_post)())) == Some(seq)
    };
    let set_hover = move |enter: bool| {
        let seq = untracked(latest_seq);
        cards.with(|c| {
            if let Some(c) = c.as_ref() {
                if enter {
                    if let Some(seq) = seq {
                        (c.set_hovered_post)(Some(seq));
                    }
                } else if seq.is_some() && (c.hovered_post)() == seq {
                    (c.set_hovered_post)(None);
                }
            }
        });
    };
    let jump_to_board = Rc::new(move || {
        let seq = untracked(latest_seq).unwrap_or(0);
        cards.with(|c| {
            if let Some(c) = c.as_ref() {
                (c.open_post)(seq);
            }
        });
    });

    let body = dynamic(move || {
        let beside = board_beside.get();
        let jump = Rc::clone(&jump_to_board);
        untracked(move || {
            if beside {
                render_bridge(parsed, self_handles, is_hovered, is_flashed, set_hover, jump).into_element()
            } else {
                render_card(
                    parsed,
                    self_handles,
                    known_handles,
                    is_hovered,
                    is_flashed,
                    set_hover,
                    cards.with(|c| c.is_some()).then_some(jump),
                    on_ask,
                )
                .into_element()
            }
        })
    });

    view()
        .group()
        .w_full()
        .items_start()
        .gap_1()
        .pt_1()
        .on_long_press(move || shown.update(|shown| *shown = !*shown))
        .child(body)
        .child(acts)
}

fn render_bridge(
    parsed: Memo<BoardUpdate>,
    self_handles: impl Fn() -> Vec<String> + Copy + 'static,
    is_hovered: impl Fn() -> bool + Copy + 'static,
    is_flashed: impl Fn() -> bool + Copy + 'static,
    set_hover: impl Fn(bool) + Copy + 'static,
    jump: Rc<dyn Fn()>,
) -> impl IntoElement {
    let touch = room::fingers();
    let jump_nav = Rc::clone(&jump);
    let seq_ref = move || {
        let seq = parsed.with(BoardUpdate::seq_label);
        if seq.is_empty() {
            tr("app.sessions_team.board")
        } else {
            tr_args("app.sessions_team.board_ref", &[("seq", &seq)])
        }
    };
    let author_text = move || {
        parsed.with(|u| {
            if u.entries.len() > 1 {
                tr_args("app.sessions_team.n_posts", &[("n", &u.entries.len())])
            } else {
                u.latest().author.display_name()
            }
        })
    };
    let preview = move || {
        let mine = self_handles();
        parsed.with(|u| preview_line(&u.latest().body, &mine))
    };
    let is_system = move || parsed.with(BoardUpdate::is_system);
    let is_user = move || parsed.with(BoardUpdate::is_user_only);
    let mentions_all = move || parsed.with(BoardUpdate::mentions_all);
    let spoken = move || SharedString::from(format!("{}, {}, {}", seq_ref(), author_text(), preview()));

    let badge = view()
        .size(px(20.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .bg(move || {
            if is_system() {
                tokens::ink(Ink::AttentionWash)
            } else if is_user() {
                tokens::ink(Ink::Selection)
            } else {
                tokens::ink(Ink::LiveWash)
            }
        })
        .text_color(move || if is_system() { tokens::ink(Ink::AttentionText) } else { tokens::ink(Ink::Live) })
        .child(icon_of(move || if is_system() { Icon::Conflict } else { Icon::Comment }, 12.0));

    nsh_base::button()
        .test_id("board-update-bridge")
        .w_full()
        .flex_row()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .min_h(px(if touch { room::touch_target() } else { 32.0 }))
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .bg(move || if is_hovered() { theme().muted } else { theme().card.opacity(0.65) })
        .border_color(move || {
            if is_flashed() {
                tokens::ink(Ink::Live)
            } else if is_hovered() {
                tokens::ink(Ink::Live).opacity(0.55)
            } else {
                theme().border
            }
        })
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).border_color(|| tokens::ink(Ink::Live).opacity(0.55)))
        .active(|s| s.bg(crate::ui::paint::MUTED))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .on_mouse_enter(move |_: &MouseEvent| set_hover(true))
        .on_mouse_leave(move |_: &MouseEvent| set_hover(false))
        .on_press(move || jump())
        .nav_focus_in_scope(10, 20, false, move || {
            jump_nav();
            true
        })
        .child(badge)
        .child(
            label(seq_ref, Type::Meta)
                .font_weight(STRONG)
                .tabular_nums()
                .flex_shrink_0()
                .text_color(crate::ui::paint::FOREGROUND),
        )
        .child(
            label(author_text, Type::Meta)
                .number_of_lines(1)
                .flex_shrink_0()
                .max_w(px(140.0))
                .text_color(crate::ui::paint::MUTED_FG),
        )
        .child(label("\u{00b7}", Type::Meta).flex_shrink_0().text_color(crate::ui::paint::MUTED_FG))
        .child(
            label(preview, Type::Meta)
                .number_of_lines(1)
                .flex_1()
                .min_w(px(0.0))
                .text_color(crate::ui::paint::MUTED_FG),
        )
        .child(when(mentions_all, || scope_pill(tr("app.sessions_team.to_all"), true)))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_0p5()
                .flex_shrink_0()
                .text_color(crate::ui::paint::LIVE)
                .child(label(tr("app.sessions_team.jump"), Type::Micro).font_weight(FontWeight::MEDIUM))
                .child(icon(Icon::External, 11.0)),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_card(
    parsed: Memo<BoardUpdate>,
    self_handles: impl Fn() -> Vec<String> + Copy + 'static,
    known_handles: impl Fn() -> Vec<String> + Copy + 'static,
    is_hovered: impl Fn() -> bool + Copy + 'static,
    is_flashed: impl Fn() -> bool + Copy + 'static,
    set_hover: impl Fn(bool) + Copy + 'static,
    open_board: Option<Rc<dyn Fn()>>,
    on_ask: impl Fn(Quote) + Copy + 'static,
) -> impl IntoElement {
    let show_all_entries = signal(false);
    let is_system = move || parsed.with(BoardUpdate::is_system);
    let is_multi = move || parsed.with(|u| u.entries.len() > 1);
    let mentions_all = move || parsed.with(BoardUpdate::mentions_all);
    let title_text = move || {
        parsed.with(|u| {
            if u.entries.len() > 1 { tr("app.sessions_team.team_board") } else { u.latest().author.display_name() }
        })
    };
    let member_tag =
        move || parsed.with(|u| if u.entries.len() == 1 { u.latest().author.member_handle() } else { None });
    let seq_suffix = move || {
        let seq = parsed.with(BoardUpdate::seq_label);
        if seq.is_empty() {
            tr("app.sessions_team.board")
        } else {
            tr_args("app.sessions_team.board_ref", &[("seq", &seq)])
        }
    };
    let updates_badge = move || {
        let count = parsed.with(|u| u.entries.len());
        tr_args("app.sessions_team.n_updates", &[("n", &count)])
    };

    let open_btn = open_board.map(|open| {
        let spoken = move || {
            let seq = parsed.with(BoardUpdate::seq_label);
            if seq.is_empty() {
                tr("app.sessions_team.open_board")
            } else {
                SharedString::from(tr_args_string("app.sessions_team.open_board_at_seq", &[("seq", &seq)]))
            }
        };
        open_board_button(open, spoken)
    });

    let header =
        view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .border_b(px(1.0))
            .border_color(|| theme().border.opacity(0.65))
            .bg(|| theme().muted.opacity(0.32))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .min_w(px(0.0))
                    .flex_1()
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(move || {
                                if is_system() { tokens::ink(Ink::AttentionText) } else { tokens::ink(Ink::Live) }
                            })
                            .child(icon_of(move || if is_system() { Icon::Conflict } else { Icon::Comment }, 13.0)),
                    )
                    .child(
                        label(title_text, Type::Meta)
                            .font_weight(STRONG)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(crate::ui::paint::FOREGROUND),
                    )
                    .child(when(
                        move || member_tag().is_some(),
                        move || {
                            label(move || member_tag().unwrap_or_default(), Type::Micro)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::MUTED_FG)
                        },
                    ))
                    .child(label("\u{00b7}", Type::Micro).text_color(crate::ui::paint::MUTED_FG))
                    .child(label(seq_suffix, Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG))
                    .child(when(is_multi, move || scope_pill(updates_badge, false)))
                    .child(when(mentions_all, || scope_pill(tr("app.sessions_team.to_all"), true))),
            )
            .child(open_btn);

    let body = dynamic(move || {
        let update = parsed.get();
        let expanded = show_all_entries.get();
        untracked(move || {
            if update.entries.len() <= 1 {
                let raw_body = update.entries.first().map(|e| e.body.clone()).unwrap_or_default();
                let cleaned = move || {
                    let mine = self_handles();
                    SharedString::from(strip_leading_self_mention(&raw_body, &mine).to_owned())
                };
                let cleaned_quote = cleaned.clone();
                return view()
                    .px_3()
                    .py_2p5()
                    .child(quotable(
                        brief_text_with_mentions(cleaned, known_handles, Type::Step),
                        cleaned_quote,
                        on_ask,
                    ))
                    .into_element();
            }

            const COLLAPSED_TAIL: usize = 3;
            let total = update.entries.len();
            let hidden = if !expanded && total > COLLAPSED_TAIL { total - COLLAPSED_TAIL } else { 0 };
            let visible = &update.entries[hidden..];

            let mut list = view();
            if hidden > 0 {
                let hidden_label = if hidden == 1 {
                    tr("app.sessions_team.show_earlier_board_post_one")
                } else {
                    SharedString::from(tr_args_string("app.sessions_team.show_earlier_board_posts", &[("n", &hidden)]))
                };
                list = list.child(
                    nsh_base::button()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .px_3()
                        .py_1p5()
                        .border_b(px(1.0))
                        .border_color(|| theme().border.opacity(0.6))
                        .text_color(crate::ui::paint::MUTED_FG)
                        .hover(|s| s.bg(|| theme().muted.opacity(0.45)).text_color(crate::ui::paint::FOREGROUND))
                        .focus_visible(focus_ring)
                        .test_id("board-update-show-earlier")
                        .on_press(move || show_all_entries.set(true))
                        .nav_focus_in_scope(10, 22, false, move || {
                            show_all_entries.set(true);
                            true
                        })
                        .child(icon(Icon::ChevronRight, 12.0))
                        .child(label(hidden_label, Type::Micro)),
                );
            }

            for (idx, entry) in visible.iter().enumerate() {
                let author = entry.author.display_name();
                let handle = entry.author.member_handle();
                let seq = entry.seq.map(|n| SharedString::from(format!("#{n}")));
                let raw_body = entry.body.clone();
                let cleaned = move || {
                    let mine = self_handles();
                    SharedString::from(strip_leading_self_mention(&raw_body, &mine).to_owned())
                };
                let cleaned_quote = cleaned.clone();
                let mut row = view().px_3().py_2().gap_1();
                if idx > 0 {
                    row = row.border_t(px(1.0)).border_color(|| theme().border.opacity(0.6));
                }
                row = row
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(
                                label(author, Type::Micro)
                                    .font_weight(STRONG)
                                    .number_of_lines(1)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .text_color(crate::ui::paint::FOREGROUND),
                            )
                            .child(handle.map(|h| {
                                label(h, Type::Micro)
                                    .number_of_lines(1)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .text_color(crate::ui::paint::MUTED_FG)
                            }))
                            .child(view().flex_1().min_w(px(0.0)))
                            .child(
                                seq.map(|s| {
                                    label(s, Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG)
                                }),
                            ),
                    )
                    .child(quotable(
                        brief_text_with_mentions(cleaned, known_handles, Type::Meta),
                        cleaned_quote,
                        on_ask,
                    ));
                list = list.child(row);
            }
            list.into_element()
        })
    });

    view()
        .test_id("board-update-card")
        .w_full()
        .rounded(crate::ui::paint::CORNER_LG)
        .overflow_hidden()
        .bg(crate::ui::paint::CARD)
        .border_1()
        .border_color(move || {
            if is_flashed() {
                tokens::ink(Ink::Live)
            } else if is_hovered() {
                tokens::ink(Ink::Live).opacity(0.55)
            } else {
                theme().border
            }
        })
        .on_mouse_enter(move |_: &MouseEvent| set_hover(true))
        .on_mouse_leave(move |_: &MouseEvent| set_hover(false))
        .child(header)
        .child(body)
}

#[cfg(test)]
mod tests {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    use super::*;

    #[test]
    fn parses_single_user_board_update_and_strips_self_mention_with_punctuation() {
        let raw = "[Team Board Update]\n\n#18 You (user):\n@root Do not use Codex, it token is very limited";
        let parsed = parse_board_update(raw, Some("Team Board (You)")).expect("should parse");
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].seq, Some(18));
        assert_eq!(parsed.entries[0].author, BoardAuthor::User);
        assert_eq!(parsed.entries[0].mentions, vec!["root"]);
        assert_eq!(
            strip_leading_self_mention(&parsed.entries[0].body, &["root".into(), "w-1g32z3".into()]),
            "Do not use Codex, it token is very limited"
        );
        assert_eq!(strip_leading_self_mention("@root: Please verify", &["root".into()]), "Please verify");
        assert_eq!(strip_leading_self_mention("@root, please verify", &["root".into()]), "please verify");
        // `@all` is preserved so broadcast scope stays clear.
        assert_eq!(strip_leading_self_mention("@all Pause Codex runs", &["root".into()]), "@all Pause Codex runs");
    }

    #[test]
    fn quoted_earlier_post_header_inside_body_does_not_split_update() {
        let raw = "[Team Board Update]\n\n#20 You (user):\nFollowing up on this:\n\n#12 @w-fe (UI):\nOld post quoted here\n\n#20 @w-fe (UI):\nSame seq also ignored";
        let parsed = parse_board_update(raw, Some("Team Board (You)")).expect("should parse");
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].seq, Some(20));
        assert_eq!(parsed.seq_label().as_ref(), "#20");
        assert!(parsed.entries[0].body.contains("#12 @w-fe (UI):"));
        assert!(parsed.entries[0].body.contains("#20 @w-fe (UI):"));
    }

    #[test]
    fn parses_multi_post_batch_including_markdown_headings_inside_body() {
        let raw = "[Team Board Update]\n\n#16 @w-wk4nx1 (Stage layout):\n@root Ready for review.\n\n#17 @w-b0ngq2 (Add iOS iPhone Duo support):\nFinished:\nTask #3 is complete.\n\n## Commits on w-1g32z3\n\n1. b4fda951f\n\n#18 You (user):\n@root Do not use Codex";
        let parsed = parse_board_update(raw, Some("Team Board (@w-wk4nx1 (Stage layout), You)")).expect("batch");
        assert_eq!(parsed.entries.len(), 3);
        assert_eq!(parsed.entries[0].seq, Some(16));
        assert_eq!(
            parsed.entries[0].author,
            BoardAuthor::Member { id: "w-wk4nx1".into(), title: "Stage layout".into() }
        );
        assert_eq!(parsed.entries[1].seq, Some(17));
        assert!(parsed.entries[1].body.contains("## Commits on w-1g32z3"));
        assert_eq!(parsed.entries[2].seq, Some(18));
        assert_eq!(parsed.entries[2].author, BoardAuthor::User);
        assert_eq!(parsed.seq_label().as_ref(), "#16\u{2013}#18");
        assert_eq!(preview_line(&parsed.entries[1].body, &["root".into()]).as_ref(), "Finished: Task #3 is complete.");
    }

    #[test]
    fn adaptive_board_update_switches_between_bridge_and_card_and_respects_evicted_posts() {
        #[component]
        fn AdaptiveBoardHarness() -> impl IntoElement {
            let beside = signal(true);
            let on_board = signal(true);
            let jumped = signal(0_u64);
            let hovered = signal(None::<u64>);
            let flashed = signal(None::<u64>);
            let said = stored(Said {
                text: "[Team Board Update]\n\n#18 You (user):\n@root Do not use Codex, it token is very limited".into(),
                from: Some("Team Board (You)".into()),
                ..Said::default()
            });
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                provide_context(TeamBoardCards {
                    board_beside: Rc::new(move |seq| beside.get() && on_board.get() && seq == Some(18)),
                    open_post: Rc::new(move |seq| jumped.set(seq)),
                    hovered_post: Rc::new(move || hovered.get()),
                    set_hovered_post: Rc::new(move |seq| hovered.set(seq)),
                    flashed_post: Rc::new(move || flashed.get()),
                    self_handles: Rc::new(|| vec!["root".into(), "w-1g32z3".into()]),
                    known_handles: Rc::new(|| vec!["all".into(), "root".into(), "w-b0ngq2".into()]),
                });
                let jumped_text = move || SharedString::from(format!("jumped:{}", jumped.get()));
                view()
                    .p_3()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("toggle-beside")
                            .on_press(move || beside.update(|v| *v = !*v))
                            .child(text("toggle")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("evict-post")
                            .on_press(move || on_board.set(false))
                            .child(text("evict")),
                    )
                    .child(text(jumped_text))
                    .child(board_update_view(move || said.get(), |_| {}, view(), signal(false)))
            })
        }

        let mut config = EngineConfig::new(Root::of::<AdaptiveBoardHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(540.0), Points(400.0));
        let mut app = Headless::start(config).unwrap();

        // When Board is open beside and contains #18: renders 1-line bridge.
        app.wait_for("id:board-update-bridge").unwrap();
        app.wait_for("text:Board #18").unwrap();
        app.wait_for("text:Do not use Codex, it token is very limited").unwrap();
        assert_eq!(app.screen().count("text:/Team Board Update/").unwrap(), 0);
        assert_eq!(app.screen().count("text:/From the agent of/").unwrap(), 0);

        app.press("id:board-update-bridge").unwrap();
        app.wait_for("text:jumped:18").unwrap();

        // When post #18 ages past the Board's 100-post window: falls back to full standalone Card.
        app.press("id:evict-post").unwrap();
        app.wait_for("id:board-update-card").unwrap();
        assert_eq!(app.screen().count("id:board-update-bridge").unwrap(), 0);

        // When Board is closed: also renders standalone Card with Open Board action.
        app.press("id:toggle-beside").unwrap();
        app.wait_for("id:board-update-card").unwrap();
        app.wait_for("id:board-update-open").unwrap();
        app.wait_for("text:Do not use Codex, it token is very limited").unwrap();
    }
}
