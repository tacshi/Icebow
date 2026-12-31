//! Adaptive Team Board update cards for the session timeline.
//!
//! When the Team Board for the same team is visible side-by-side in a docked Stage AND still holds
//! the referenced post (`board_beside(seq) == true`), a Team Board delivery renders as a quiet,
//! single-line Board Bridge that cross-highlights and jumps to the post on the Board — eliminating
//! side-by-side message duplication. When the Board is closed, on another tab, in a mobile sheet,
//! on a child session inside Stage, or when an older post has aged past the Board's 100-post
//! window, the update renders as a compact digest card (2 lines per entry in batches, 3 lines for
//! a single long post) with one-tap jump to the Stage Board and an optional inline expand toggle
//! for full Markdown reading and quoting. Where the session is in no team there is no Board, and
//! the card names none.

use std::rc::Rc;

use icebow_proto::{Quote, parse_board_mentions};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::super::{BOARD_BUILTIN_HANDLES, Finding, brief_text_with_mentions, prose::quotable};
use crate::{
    i18n::{tr, tr_args, tr_args_string},
    timeline::Said,
    ui::{
        button::{NavFocusable, Size, focus_ring, pressable, sized_button},
        icons::{Icon, icon, icon_of},
        motion, room,
        session::parallel_tree::inset_row_divider,
        settings::choices::touch_hit_slop,
        text::{STRONG, Type, label, mono},
        tokens::{self, Ink},
    },
};

/// How Team Board update cards in a session timeline talk to the companion Team Board surface.
#[derive(Clone)]
pub struct TeamBoardCards {
    /// Whether there is a Board to open: a session that started only one other leads no team, though
    /// what that one reports comes as a board post too.
    pub has_board: Rc<dyn Fn() -> bool>,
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

/// Thresholds for folding long board updates into compact inline digest rows in the timeline.
const SINGLE_DIGEST_MAX_CHARS: usize = 220;
const SINGLE_DIGEST_MAX_LINES: usize = 3;
const MULTI_DIGEST_MAX_CHARS: usize = 150;
const MULTI_DIGEST_MAX_LINES: usize = 2;

/// Parsed status prefix from turn-report board updates (`Finished:` / `Failed:`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryStatus {
    None,
    Done,
    Failed,
}

/// Strips redundant leading self-mention and separates a lone `Finished:` / `Failed:` prefix line
/// into a structured badge plus the remaining body.
fn split_entry_status<'a>(body: &'a str, self_handles: &[String]) -> (EntryStatus, &'a str) {
    let cleaned = strip_leading_self_mention(body, self_handles);
    let mut lines = cleaned.lines();
    let Some(first) = lines.next().map(str::trim) else {
        return (EntryStatus::None, cleaned);
    };
    let status = match first {
        "Finished:" => EntryStatus::Done,
        "Failed:" => EntryStatus::Failed,
        _ => return (EntryStatus::None, cleaned),
    };
    let rest = cleaned.split_once('\n').map_or("", |(_, tail)| tail.trim_start());
    if rest.is_empty() { (EntryStatus::None, cleaned) } else { (status, rest) }
}

/// Approximate display width in narrow-character columns (counting non-ASCII glyphs such as CJK
/// ideographs as 2 columns so line-count and fold thresholds remain accurate across scripts).
fn display_columns(text: &str) -> usize {
    text.chars().map(|ch| if ch.is_ascii() { 1 } else { 2 }).sum()
}

/// Approximate wrapped line count for the `Show full post · N lines` inline toggle.
fn entry_line_count(body: &str) -> usize {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return 0;
    }
    trimmed.lines().map(|line| display_columns(line.trim()).div_ceil(76).max(1)).sum()
}

/// Whether `body` exceeds the compact timeline digest budget for single or batched entries.
fn is_long_entry(body: &str, self_handles: &[String], multi: bool) -> bool {
    let (_, rest) = split_entry_status(body, self_handles);
    let max_cols = if multi { MULTI_DIGEST_MAX_CHARS } else { SINGLE_DIGEST_MAX_CHARS };
    let max_lines = if multi { MULTI_DIGEST_MAX_LINES } else { SINGLE_DIGEST_MAX_LINES };
    let non_empty_lines = rest.lines().filter(|l| !l.trim().is_empty()).count();
    let has_block_md = rest.lines().any(|line| {
        let t = line.trim_start();
        t.starts_with("```") || t.starts_with("# ") || t.starts_with("## ") || t.starts_with("1. ")
    });
    display_columns(rest) > max_cols || non_empty_lines > max_lines || (has_block_md && non_empty_lines > 1)
}

/// Compact plain-text digest of a board entry (2–3 lines clamped in UI), collapsing markdown noise
/// and blank lines into readable summary text. Falls back to leading code lines when the entry
/// consists solely of fenced code blocks so cards never render blank.
fn digest_preview(body: &str, self_handles: &[String]) -> SharedString {
    const MAX_PREVIEW_CHARS: usize = 340;
    let (_, rest) = split_entry_status(body, self_handles);
    let mut out = String::new();
    let mut code_fallback = String::new();
    let mut in_fence = false;
    for raw in rest.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        if in_fence {
            if code_fallback.chars().count() < MAX_PREVIEW_CHARS {
                if !code_fallback.is_empty() {
                    code_fallback.push(' ');
                }
                code_fallback.push_str(trimmed);
            }
            continue;
        }
        let plain = strip_md_inline(trimmed);
        if plain.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&plain);
        if out.chars().count() >= MAX_PREVIEW_CHARS {
            break;
        }
    }
    let chosen = if out.is_empty() { code_fallback } else { out };
    let mut chars = chosen.chars();
    let head: String = chars.by_ref().take(MAX_PREVIEW_CHARS).collect();
    if chars.next().is_some() {
        SharedString::from(format!("{}\u{2026}", head.trim_end()))
    } else {
        SharedString::from(head)
    }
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

fn entry_status_pill(status: EntryStatus) -> Option<View> {
    let (label_key, bg, fg): (&'static str, tokens::ColorFn, tokens::ColorFn) = match status {
        EntryStatus::None => return None,
        EntryStatus::Done => ("common.done", crate::ui::paint::SUCCESS_WASH, crate::ui::paint::SUCCESS),
        EntryStatus::Failed => {
            ("app.sessions_team.failed", crate::ui::paint::DANGER_WASH, crate::ui::paint::DESTRUCTIVE)
        }
    };
    Some(
        view()
            .flex_shrink_0()
            .px_1p5()
            .py(px(1.5))
            .rounded(px(5.0))
            .bg(bg)
            .child(label(tr(label_key), Type::Micro).font_weight(STRONG).text_color(fg)),
    )
}

fn board_emblem(is_system: impl Fn() -> bool + Copy + 'static, is_user: impl Fn() -> bool + Copy + 'static) -> View {
    view()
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
        .accessibility_elements_hidden(true)
        .child(icon_of(move || if is_system() { Icon::Conflict } else { Icon::Comment }, 12.0))
}

fn scope_pill(label_text: impl IntoReactive<SharedString>, live: bool) -> View {
    view()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.5))
        .rounded(px(5.0))
        .bg(move || if live { tokens::ink(Ink::LiveWash) } else { theme().muted })
        .child(
            label(label_text, Type::Micro)
                .font_weight(if live { STRONG } else { FontWeight::MEDIUM })
                .text_color(move || if live { tokens::ink(Ink::Live) } else { theme().muted_foreground }),
        )
}

fn open_board_button(
    open: impl Fn() + Copy + 'static,
    spoken: impl Fn() -> SharedString + 'static,
) -> impl IntoElement {
    let scale = motion::press_scale(false);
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
        .on_press(open)
        .nav_focus_in_scope(10, 20, false, move || {
            open();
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
    let shown_update = ShownUpdate::new(of);
    let body = dynamic(move || {
        let beside = shown_update.is_beside_board();
        untracked(move || match beside {
            true => shown_update.bridge().into_element(),
            false => shown_update.card(on_ask).into_element(),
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

/// A Team Board update as the timeline shows it, with the Board it may light up on and open.
#[derive(Clone, Copy)]
struct ShownUpdate {
    update: Memo<BoardUpdate>,
    cards: Stored<Option<TeamBoardCards>>,
    has_board: Memo<bool>,
    beside_board: Memo<bool>,
}

impl ShownUpdate {
    fn new(of: impl Fn() -> Said + Copy + 'static) -> Self {
        let cards = stored(use_context::<TeamBoardCards>());
        let update = computed(move || {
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
        let has_board = computed(move || cards.with(|c| c.as_ref().is_some_and(|c| (c.has_board)())));
        let beside_board = computed(move || {
            let holds = |c: &TeamBoardCards| update.with(|u| u.entries.iter().all(|entry| (c.board_beside)(entry.seq)));
            cards.with(|c| c.as_ref().is_some_and(holds))
        });
        Self { update, cards, has_board, beside_board }
    }

    fn is_beside_board(self) -> bool {
        self.beside_board.get()
    }

    fn with_cards<T>(self, read: impl FnOnce(&TeamBoardCards) -> T) -> Option<T> {
        self.cards.with(|cards| cards.as_ref().map(read))
    }

    /// Its newest post there is on the Board. Without a Board there is nothing to light up together
    /// with.
    fn seq_on_board(self) -> Option<u64> {
        self.has_board.get().then(|| self.update.with(BoardUpdate::latest_seq)).flatten()
    }

    fn is_hovered(self) -> bool {
        self.seq_on_board().is_some_and(|seq| self.with_cards(|c| (c.hovered_post)()).flatten() == Some(seq))
    }

    fn is_flashed(self) -> bool {
        self.seq_on_board().is_some_and(|seq| self.with_cards(|c| (c.flashed_post)()).flatten() == Some(seq))
    }

    fn set_hovered(self, hovered: bool) {
        let (latest, on_board) = untracked(|| (self.update.with(BoardUpdate::latest_seq), self.seq_on_board()));
        self.with_cards(|c| {
            if hovered {
                if on_board.is_some() {
                    (c.set_hovered_post)(on_board);
                }
            } else if latest.is_some() && (c.hovered_post)() == latest {
                (c.set_hovered_post)(None);
            }
        });
    }

    fn open_board(self) {
        let seq = untracked(|| self.update.with(BoardUpdate::latest_seq)).unwrap_or(0);
        self.open_board_at(seq);
    }

    fn open_board_at(self, seq: u64) {
        self.with_cards(|c| (c.open_post)(seq));
    }

    fn set_entry_hovered(self, seq: u64, hovered: bool) {
        if !untracked(|| self.has_board.get()) {
            return;
        }
        self.with_cards(|c| {
            if hovered {
                (c.set_hovered_post)(Some(seq));
            } else if (c.hovered_post)() == Some(seq) {
                (c.set_hovered_post)(None);
            }
        });
    }

    fn known_handles(self) -> Vec<String> {
        let mut all = self.with_cards(|c| (c.known_handles)()).unwrap_or_default();
        for builtin in BOARD_BUILTIN_HANDLES {
            if !all.iter().any(|h| h.eq_ignore_ascii_case(builtin)) {
                all.push(builtin.to_owned());
            }
        }
        all
    }

    fn self_handles(self) -> Vec<String> {
        self.with_cards(|c| (c.self_handles)()).unwrap_or_default()
    }

    fn is_system(self) -> bool {
        self.update.with(BoardUpdate::is_system)
    }

    fn mentions_all(self) -> bool {
        self.update.with(BoardUpdate::mentions_all)
    }

    /// `Board #18`, or just `Board` when its posts have no numbers.
    fn seq_ref(self) -> SharedString {
        let seq = self.update.with(BoardUpdate::seq_label);
        if seq.is_empty() {
            tr("app.sessions_team.board")
        } else {
            tr_args("app.sessions_team.board_ref", &[("seq", &seq)])
        }
    }

    fn border(self) -> AdaptiveColor {
        if self.is_flashed() {
            tokens::ink(Ink::Live)
        } else if self.is_hovered() {
            tokens::ink(Ink::Live).opacity(0.55)
        } else {
            theme().border
        }
    }

    fn bridge(self) -> impl IntoElement {
        let touch = room::fingers();
        let author_text = move || {
            self.update.with(|u| {
                if u.entries.len() > 1 {
                    tr_args("app.sessions_team.n_posts", &[("n", &u.entries.len())])
                } else {
                    u.latest().author.display_name()
                }
            })
        };
        let preview = move || {
            let mine = self.self_handles();
            self.update.with(|u| preview_line(&u.latest().body, &mine))
        };
        let is_user = move || self.update.with(BoardUpdate::is_user_only);
        let spoken = move || SharedString::from(format!("{}, {}, {}", self.seq_ref(), author_text(), preview()));

        let badge = board_emblem(move || self.is_system(), is_user);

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
            .bg(move || if self.is_hovered() { theme().muted } else { theme().card.opacity(0.65) })
            .border_color(move || self.border())
            .transition_colors()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED).border_color(|| tokens::ink(Ink::Live).opacity(0.55)))
            .active(|s| s.bg(crate::ui::paint::MUTED))
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(spoken()))
            .on_mouse_enter(move |_: &MouseEvent| self.set_hovered(true))
            .on_mouse_leave(move |_: &MouseEvent| self.set_hovered(false))
            .on_press(move || self.open_board())
            .nav_focus_in_scope(10, 20, false, move || {
                self.open_board();
                true
            })
            .child(badge)
            .child(
                label(move || self.seq_ref(), Type::Meta)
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
            .child(when(move || self.mentions_all(), || scope_pill(tr("app.sessions_team.to_all"), true)))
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

    fn card(self, on_ask: impl Fn(Quote) + Copy + 'static) -> impl IntoElement {
        let Self { update, has_board, .. } = self;
        let show_all_entries = signal(false);
        let expanded_inline = signal(false);
        let finding = use_context::<Finding>();
        let find_hit = computed(move || finding.is_some_and(Finding::matches_here));
        let is_multi = move || update.with(|u| u.entries.len() > 1);
        let is_user = move || update.with(BoardUpdate::is_user_only);
        let updates_count = move || {
            let count = update.with(|u| u.entries.len());
            tr_args("app.sessions_team.n_updates", &[("n", &count)])
        };
        let title_text = move || match (is_multi(), has_board.get()) {
            (true, true) => tr("app.sessions_team.team_board"),
            (true, false) => updates_count(),
            (false, _) => update.with(|u| u.latest().author.display_name()),
        };
        let member_tag =
            move || update.with(|u| if u.entries.len() == 1 { u.latest().author.member_handle() } else { None });
        let single_status = computed(move || {
            let mine = self.self_handles();
            update.with(|u| {
                if u.entries.len() == 1 { split_entry_status(&u.latest().body, &mine).0 } else { EntryStatus::None }
            })
        });
        let fold_info = computed(move || {
            let mine = self.self_handles();
            update.with(|u| {
                let multi = u.entries.len() > 1;
                let any_long = u.entries.iter().any(|e| is_long_entry(&e.body, &mine, multi));
                let single_lines = if !multi {
                    let (_, rest) = split_entry_status(&u.latest().body, &mine);
                    entry_line_count(rest)
                } else {
                    0
                };
                (any_long, multi, single_lines)
            })
        });

        let open_btn = when(
            move || has_board.get(),
            move || {
                let spoken = move || {
                    let seq = update.with(BoardUpdate::seq_label);
                    if seq.is_empty() {
                        tr("app.sessions_team.open_board")
                    } else {
                        SharedString::from(tr_args_string("app.sessions_team.open_board_at_seq", &[("seq", &seq)]))
                    }
                };
                open_board_button(move || self.open_board(), spoken)
            },
        );

        let header = view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .border_b(px(0.5))
            .border_color(|| theme().border.opacity(0.65))
            .bg(|| theme().muted.opacity(0.38))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .min_w(px(0.0))
                    .flex_1()
                    .child(board_emblem(move || self.is_system(), is_user))
                    .child(
                        label(title_text, Type::Meta)
                            .font_weight(STRONG)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(crate::ui::paint::FOREGROUND),
                    )
                    .child(when(
                        move || member_tag().is_some(),
                        move || {
                            mono(move || member_tag().unwrap_or_default(), Type::Micro)
                                .number_of_lines(1)
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::MUTED_FG)
                                .opacity(0.84)
                        },
                    ))
                    .child(dynamic(move || entry_status_pill(single_status.get())))
                    .child(when(
                        move || has_board.get(),
                        move || {
                            view()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::MUTED_FG)
                                .child(label("\u{00b7}", Type::Micro).opacity(0.55))
                                .child(mono(move || self.seq_ref(), Type::Micro).tabular_nums())
                        },
                    ))
                    .child(when(move || is_multi() && has_board.get(), move || scope_pill(updates_count, false)))
                    .child(when(move || self.mentions_all(), || scope_pill(tr("app.sessions_team.to_all"), true))),
            )
            .child(open_btn);

        let body = dynamic(move || {
            let now = update.get();
            let auto_open = find_hit.get();
            let show_all = show_all_entries.get() || auto_open;
            let inline_open = expanded_inline.get() || auto_open;
            let can_open_board = has_board.get();
            let (any_long, _, _) = fold_info.get();
            untracked(move || {
                if now.entries.len() <= 1 {
                    self.single_entry_body(&now, any_long && !inline_open, on_ask)
                } else {
                    self.multi_entry_body(&now, show_all, inline_open, can_open_board, show_all_entries, on_ask)
                }
            })
        });

        // Multi-entry cards clamp every entry to 2 plain-text lines in digest mode, so always offer
        // inline expansion (for CJK / narrow viewports, links, @mentions, quoting, and boardless sessions).
        let show_footer = move || {
            let (any_long, multi, _) = fold_info.get();
            any_long || multi
        };
        let footer = when(show_footer, move || {
            let touch = room::fingers();
            let btn_h = if touch { 30.0 } else { 22.0 };
            let slop = touch_hit_slop(btn_h);
            let is_open = move || expanded_inline.get() || find_hit.get();
            let toggle = move || expanded_inline.update(|open| *open = !*open);
            let toggle_label = move || {
                let (_, multi, lines) = fold_info.get();
                if is_open() {
                    if multi {
                        tr("app.sessions_team.board_collapse_long")
                    } else {
                        tr("app.sessions_team.board_collapse_post")
                    }
                } else if multi {
                    tr("app.sessions_team.board_expand_all")
                } else {
                    tr_args("app.sessions_team.board_show_full_post", &[("lines", &lines)])
                }
            };
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_1p5()
                .border_t(px(0.5))
                .border_color(|| theme().border.opacity(0.65))
                .bg(|| theme().muted.opacity(0.32))
                .child(
                    pressable()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .h(px(btn_h))
                        .when(!is_desktop(), |b| b.min_w(px(room::touch_target())).hit_slop(slop))
                        .px_1p5()
                        .rounded(px(5.0))
                        .text_color(crate::ui::paint::LIVE)
                        .transition_colors()
                        .duration(motion::INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(crate::ui::paint::LIVE_WASH))
                        .expanded(move || Some(is_open()))
                        .test_id("board-update-toggle-inline")
                        .on_press(toggle)
                        .nav_focus_in_scope(10, 24, false, move || {
                            toggle();
                            true
                        })
                        .child(icon_of(move || if is_open() { Icon::ChevronUp } else { Icon::ChevronDown }, 12.0))
                        .child(label(toggle_label, Type::Micro).font_weight(FontWeight::MEDIUM)),
                )
        });

        view()
            .test_id("board-update-card")
            .w_full()
            .rounded(crate::ui::paint::CORNER_LG)
            .overflow_hidden()
            .bg(crate::ui::paint::CARD)
            .border_1()
            .border_color(move || self.border())
            .on_mouse_enter(move |_: &MouseEvent| self.set_hovered(true))
            .on_mouse_leave(move |_: &MouseEvent| self.set_hovered(false))
            .child(header)
            .child(body)
            .child(footer)
    }

    fn single_entry_body(self, now: &BoardUpdate, folded: bool, on_ask: impl Fn(Quote) + Copy + 'static) -> AnyElement {
        let raw_body = now.entries.first().map(|e| e.body.clone()).unwrap_or_default();
        if folded {
            let preview = digest_preview(&raw_body, &self.self_handles());
            return view()
                .px_3p5()
                .py_2p5()
                .child(
                    label(preview, Type::Meta)
                        .line_height(px(18.5))
                        .number_of_lines(3)
                        .text_color(crate::ui::paint::FOREGROUND),
                )
                .into_element();
        }
        let known_handles = move || self.known_handles();
        let cleaned = move || {
            let mine = self.self_handles();
            SharedString::from(split_entry_status(&raw_body, &mine).1.to_owned())
        };
        let cleaned_quote = cleaned.clone();
        view()
            .px_3p5()
            .py_2p5()
            .child(quotable(brief_text_with_mentions(cleaned, known_handles, Type::Step), cleaned_quote, on_ask))
            .into_element()
    }

    fn multi_entry_body(
        self,
        now: &BoardUpdate,
        expanded_earlier: bool,
        expanded_inline: bool,
        can_open_board: bool,
        show_all_entries: Signal<bool>,
        on_ask: impl Fn(Quote) + Copy + 'static,
    ) -> AnyElement {
        const COLLAPSED_TAIL: usize = 3;
        let known_handles = move || self.known_handles();
        let mine = self.self_handles();
        let total = now.entries.len();
        let hidden = if !expanded_earlier && total > COLLAPSED_TAIL { total - COLLAPSED_TAIL } else { 0 };
        let visible = &now.entries[hidden..];

        let mut list = view().p_1p5().gap_0p5();
        if hidden > 0 {
            let hidden_label = if hidden == 1 {
                tr("app.sessions_team.show_earlier_board_post_one")
            } else {
                SharedString::from(tr_args_string("app.sessions_team.show_earlier_board_posts", &[("n", &hidden)]))
            };
            list = list.child(
                pressable()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .px_2p5()
                    .py_1p5()
                    .rounded(crate::ui::paint::CORNER_SM)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .transition_colors()
                    .duration(motion::INSTANT)
                    .ease_out()
                    .hover(|s| s.bg(|| theme().muted.opacity(0.65)).text_color(crate::ui::paint::FOREGROUND))
                    .test_id("board-update-show-earlier")
                    .on_press(move || show_all_entries.set(true))
                    .nav_focus_in_scope(10, 22, false, move || {
                        show_all_entries.set(true);
                        true
                    })
                    .child(icon(Icon::ChevronRight, 12.0))
                    .child(label(hidden_label, Type::Micro)),
            );
            list = list.child(inset_row_divider(10.0));
        }

        for (idx, entry) in visible.iter().enumerate() {
            if idx > 0 {
                list = list.child(inset_row_divider(10.0));
            }
            let author = entry.author.display_name();
            let handle = entry.author.member_handle();
            let seq_num = entry.seq;
            let seq_label = seq_num.map(|n| SharedString::from(format!("#{n}")));
            let (status, _) = split_entry_status(&entry.body, &mine);

            let top_line = view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .gap_1p5()
                        .child(
                            label(author.clone(), Type::Meta)
                                .font_weight(STRONG)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::FOREGROUND),
                        )
                        .child(handle.map(|h| {
                            mono(h, Type::Micro)
                                .number_of_lines(1)
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::MUTED_FG)
                                .opacity(0.84)
                        }))
                        .child(entry_status_pill(status)),
                )
                .child(seq_label.filter(|_| can_open_board).map(|s| {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_0p5()
                        .flex_shrink_0()
                        .text_color(crate::ui::paint::MUTED_FG)
                        .child(mono(s, Type::Micro).tabular_nums())
                        .child((!expanded_inline).then(|| icon(Icon::ChevronRight, 11.5)))
                }));

            if !expanded_inline {
                let preview = digest_preview(&entry.body, &mine);
                let preview_el = label(preview, Type::Meta)
                    .line_height(px(18.0))
                    .number_of_lines(2)
                    .text_color(crate::ui::paint::MUTED_FG);
                if let Some(seq) = seq_num
                    && can_open_board
                {
                    let spoken = tr_args_string("app.sessions_team.open_board_at_seq", &[("seq", &format!("#{seq}"))]);
                    list = list.child(
                        pressable()
                            .w_full()
                            .px_2p5()
                            .py_2()
                            .gap_1()
                            .rounded(crate::ui::paint::CORNER_SM)
                            .transition_colors()
                            .duration(motion::INSTANT)
                            .ease_out()
                            .hover(|s| s.bg(|| theme().muted.opacity(0.65)))
                            .active(|s| s.bg(|| theme().muted.opacity(0.85)))
                            .test_id(&format!("board-update-entry-{seq}"))
                            .accessibility_label(move || Some(SharedString::from(spoken.clone())))
                            .on_mouse_enter(move |_: &MouseEvent| self.set_entry_hovered(seq, true))
                            .on_mouse_leave(move |_: &MouseEvent| self.set_entry_hovered(seq, false))
                            .on_press(move || self.open_board_at(seq))
                            .child(top_line)
                            .child(preview_el),
                    );
                } else {
                    list = list.child(
                        view()
                            .px_2p5()
                            .py_2()
                            .gap_1()
                            .rounded(crate::ui::paint::CORNER_SM)
                            .child(top_line)
                            .child(preview_el),
                    );
                }
            } else {
                let raw_body = entry.body.clone();
                let cleaned = move || {
                    let mine = self.self_handles();
                    SharedString::from(split_entry_status(&raw_body, &mine).1.to_owned())
                };
                let cleaned_quote = cleaned.clone();
                list = list.child(
                    view().px_2p5().py_2().gap_1p5().rounded(crate::ui::paint::CORNER_SM).child(top_line).child(
                        quotable(brief_text_with_mentions(cleaned, known_handles, Type::Meta), cleaned_quote, on_ask),
                    ),
                );
            }
        }
        list.into_element()
    }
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
    fn without_a_board_several_updates_name_each_author_once_and_nothing_lights_up() {
        #[component]
        fn BoardlessHarness() -> impl IntoElement {
            let hovered = signal(None::<u64>);
            let said = stored(Said {
                text: "[Team Board Update]\n\n#3 @w-fe (Frontend):\nThe panel is ready.\n\n#4 System:\nWakes paused."
                    .into(),
                from: Some("Team Board (@w-fe (Frontend), System)".into()),
                ..Said::default()
            });
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                provide_context(TeamBoardCards {
                    has_board: Rc::new(|| false),
                    board_beside: Rc::new(|_| false),
                    open_post: Rc::new(|_| {}),
                    hovered_post: Rc::new(move || hovered.get()),
                    set_hovered_post: Rc::new(move |seq| hovered.set(seq)),
                    flashed_post: Rc::new(|| None),
                    self_handles: Rc::new(|| vec!["root".into()]),
                    known_handles: Rc::new(|| vec!["w-fe".into()]),
                });
                view()
                    .p_3()
                    .child(text(move || SharedString::from(format!("hovered:{:?}", hovered.get()))))
                    .child(board_update_view(move || said.get(), |_| {}, view(), signal(false)))
            })
        }

        let mut config = EngineConfig::new(Root::of::<BoardlessHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(540.0), Points(400.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:2 updates").unwrap();
        for once in ["text:Frontend", "text:@w-fe", "text:Host", "text:2 updates"] {
            assert_eq!(app.screen().count(once).unwrap(), 1, "{once}");
        }
        assert_eq!(app.screen().count("text:/Board|#3|#4/").unwrap(), 0);
        app.hover("id:board-update-card").unwrap();
        app.wait_for("text:hovered:None").unwrap();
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
                    has_board: Rc::new(|| true),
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

        // When Board is closed: also renders standalone Card with Open Board action (short post has no fold footer).
        app.press("id:toggle-beside").unwrap();
        app.wait_for("id:board-update-card").unwrap();
        app.wait_for("id:board-update-open").unwrap();
        app.wait_for("text:Do not use Codex, it token is very limited").unwrap();
        assert!(app.screen().layout("id:board-update-toggle-inline").unwrap().is_none());
    }

    #[test]
    fn long_multi_entry_board_card_stays_compact_jumps_per_entry_and_toggles_inline_expand() {
        #[component]
        fn CompactDigestHarness() -> impl IntoElement {
            let jumped = signal(0_u64);
            let hovered = signal(None::<u64>);
            let long_report = concat!(
                "[Team Board Update]\n\n",
                "#1 @w-jg2pta (Investigate Icebow named servers open questions):\n",
                "Named servers findings handed over: named-servers-findings.md\n",
                "1. Node 24.24.0 fetch, node:https, and global WebSocket all use CONNECT with NODE_USE_ENV_PROXY=1.\n",
                "2. Plain http:// breaks a CONNECT-only proxy; local HTTP servers need plain HTTP forwarding.\n",
                "3. macOS (deny network*) leaves com.apple.dnssd.service Mach XPC open.\n",
                "4. macOS SBPL rejects literal 127.0.0.1:<port> at compile time.\n",
                "5. Slack needs slack.com and *.slack.com.\n",
                "6. Atlassian needs api.atlassian.com.\n\n",
                "#2 @w-jg2pta (Investigate Icebow named servers open questions):\n",
                "Finished:\n",
                "Settled all three Named Servers questions experimentally on macOS 27.3.1.\n\n",
                "1. Node.js and the proxy tested live on v24.24.0 and v26.15.1.\n",
                "2. macOS sandbox-exec verified Mach XPC DNS behavior and localhost SBPL syntax.\n",
                "3. Domain allowlists audited across all connectors."
            );
            let said = stored(Said {
                text: long_report.into(),
                from: Some("Team Board (@w-jg2pta (Investigate Icebow named servers open questions))".into()),
                ..Said::default()
            });
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                provide_context(TeamBoardCards {
                    has_board: Rc::new(|| true),
                    board_beside: Rc::new(|_| false),
                    open_post: Rc::new(move |seq| jumped.set(seq)),
                    hovered_post: Rc::new(move || hovered.get()),
                    set_hovered_post: Rc::new(move |seq| hovered.set(seq)),
                    flashed_post: Rc::new(|| None),
                    self_handles: Rc::new(|| vec!["root".into()]),
                    known_handles: Rc::new(|| vec!["w-jg2pta".into()]),
                });
                view()
                    .p_3()
                    .gap_2()
                    .child(text(move || SharedString::from(format!("jumped:{}", jumped.get()))))
                    .child(board_update_view(move || said.get(), |_| {}, view(), signal(false)))
            })
        }

        let mut config = EngineConfig::new(Root::of::<CompactDigestHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(600.0), Points(900.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:board-update-card").unwrap();
        app.wait_for("id:board-update-entry-1").unwrap();
        app.wait_for("id:board-update-entry-2").unwrap();
        app.wait_for("id:board-update-toggle-inline").unwrap();
        app.wait_for("text:Done").unwrap();

        // Compact by default so the chat timeline stays scannable.
        let compact_h = app.screen().layout("id:board-update-card").unwrap().unwrap().bounds.size.height.0;
        assert!(compact_h < 280.0, "compact multi-entry card must stay short, got {compact_h}");

        // Clicking entry #1 jumps specifically to post #1; Open Board jumps to latest (#2).
        app.press("id:board-update-entry-1").unwrap();
        app.wait_for("text:jumped:1").unwrap();
        app.press("id:board-update-open").unwrap();
        app.wait_for("text:jumped:2").unwrap();

        // Inline expand reveals full Markdown content, then collapses back to the compact height.
        assert_eq!(app.screen().accessibility_state("id:board-update-toggle-inline").unwrap().expanded, Some(false));
        app.press("id:board-update-toggle-inline").unwrap();
        assert_eq!(app.screen().accessibility_state("id:board-update-toggle-inline").unwrap().expanded, Some(true));
        let expanded_h = app.screen().layout("id:board-update-card").unwrap().unwrap().bounds.size.height.0;
        assert!(
            expanded_h > compact_h + 120.0,
            "inline expand must show full entries (compact={compact_h}, expanded={expanded_h})"
        );
        app.press("id:board-update-toggle-inline").unwrap();
        let collapsed_h = app.screen().layout("id:board-update-card").unwrap().unwrap().bounds.size.height.0;
        assert!((collapsed_h - compact_h).abs() < 2.0, "collapsing restores compact height");
    }

    #[test]
    fn multi_entry_cjk_and_code_only_board_posts_remain_readable_and_expandable() {
        // Code-only post must never produce an empty digest preview.
        let code_only = "```rust\nfn verify_handshake(token: &str) -> bool {\n    !token.is_empty()\n}\n```";
        let preview = digest_preview(code_only, &["root".into()]);
        assert!(
            preview.contains("fn verify_handshake"),
            "code-only digest preview must fall back to leading code lines, got: {preview:?}"
        );

        // Multi-entry batch with a ~110-char CJK post and a code-only post must still offer inline expansion.
        #[component]
        fn CjkAndCodeHarness() -> impl IntoElement {
            let text = concat!(
                "[Team Board Update]\n\n",
                "#5 @w-fe (前端精修):\n",
                "已完成左侧栏会话行、配额圆环、底部上下文条与内联审批卡片的全部精修工作，并在窄屏手机与分栏视图下确认没有换行挤压或文字截断问题，详情见设计记录文档。\n\n",
                "#6 @w-be (协议验证):\n",
                "```rust\nfn verify_handshake(token: &str) -> bool { !token.is_empty() }\n```"
            );
            let said = stored(Said {
                text: text.into(),
                from: Some("Team Board (@w-fe (前端精修), @w-be (协议验证))".into()),
                ..Said::default()
            });
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                provide_context(TeamBoardCards {
                    has_board: Rc::new(|| false),
                    board_beside: Rc::new(|_| false),
                    open_post: Rc::new(|_| {}),
                    hovered_post: Rc::new(|| None),
                    set_hovered_post: Rc::new(|_| {}),
                    flashed_post: Rc::new(|| None),
                    self_handles: Rc::new(|| vec!["root".into()]),
                    known_handles: Rc::new(|| vec!["w-fe".into(), "w-be".into()]),
                });
                view().w(px(360.0)).p_3().child(board_update_view(move || said.get(), |_| {}, view(), signal(false)))
            })
        }

        let mut config = EngineConfig::new(Root::of::<CjkAndCodeHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(400.0), Points(700.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:board-update-card").unwrap();
        app.wait_for("text:/verify_handshake/").unwrap();
        app.wait_for("id:board-update-toggle-inline").unwrap();
        let compact_h = app.screen().layout("id:board-update-card").unwrap().unwrap().bounds.size.height.0;

        app.press("id:board-update-toggle-inline").unwrap();
        assert_eq!(app.screen().accessibility_state("id:board-update-toggle-inline").unwrap().expanded, Some(true));
        let expanded_h = app.screen().layout("id:board-update-card").unwrap().unwrap().bounds.size.height.0;
        assert!(
            expanded_h > compact_h,
            "inline expand must reveal full CJK & code content (compact={compact_h}, expanded={expanded_h})"
        );
    }

    #[test]
    fn find_auto_expands_folded_board_card_and_reveals_earlier_entries() {
        use crate::{
            timeline::{Block, Said as TimelineSaid},
            ui::session::turn::history,
        };

        #[component]
        fn FindBoardHarness() -> impl IntoElement {
            let query = signal(None::<String>);
            let finding = Finding::provide(move || query.get());
            let batch = concat!(
                "[Team Board Update]\n\n",
                "#1 @w-a (Alpha):\nFirst post mentions needle-alpha in hidden earlier entry.\n\n",
                "#2 @w-b (Beta):\nSecond update body.\n\n",
                "#3 @w-c (Gamma):\nThird update body.\n\n",
                "#4 @w-d (Delta):\nFourth update body."
            );
            let blocks = stored(Rc::new(vec![Block::Said(TimelineSaid {
                text: batch.into(),
                from: Some("Team Board (@w-a (Alpha))".into()),
                ..TimelineSaid::default()
            })]));
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                provide_context(TeamBoardCards {
                    has_board: Rc::new(|| true),
                    board_beside: Rc::new(|_| false),
                    open_post: Rc::new(|_| {}),
                    hovered_post: Rc::new(|| None),
                    set_hovered_post: Rc::new(|_| {}),
                    flashed_post: Rc::new(|| None),
                    self_handles: Rc::new(|| vec!["root".into()]),
                    known_handles: Rc::new(|| vec!["w-a".into()]),
                });
                view()
                    .w(px(540.0))
                    .p_3()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("find-alpha")
                            .on_press(move || query.set(Some("needle-alpha".to_owned())))
                            .child(text("Find")),
                    )
                    .child(
                        nsh_base::button().test_id("find-clear").on_press(move || query.set(None)).child(text("Clear")),
                    )
                    .child(text(move || {
                        let (at, total) = finding.at();
                        SharedString::from(format!("found:{at}/{total}"))
                    }))
                    .child(history(move || blocks.get(), None, |_| {}, |_, _| {}, |_| {}, |_| {}, |_| {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<FindBoardHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(600.0), Points(700.0));
        let mut app = Headless::start(config).unwrap();

        // Initially entry #1 is collapsed behind "show earlier" and digest mode is closed.
        app.wait_for("id:board-update-show-earlier").unwrap();
        assert_eq!(app.screen().count("text:/needle-alpha/").unwrap(), 0);
        assert_eq!(app.screen().accessibility_state("id:board-update-toggle-inline").unwrap().expanded, Some(false));

        // Searching for text in the hidden entry automatically expands the board card and reveals it.
        app.press("id:find-alpha").unwrap();
        app.wait_for("text:found:1/1").unwrap();
        app.wait_for("text:/needle-alpha/").unwrap();
        assert_eq!(app.screen().accessibility_state("id:board-update-toggle-inline").unwrap().expanded, Some(true));

        // Clearing Find folds the card back cleanly.
        app.press("id:find-clear").unwrap();
        app.wait_for("text:found:0/0").unwrap();
        assert_eq!(app.screen().accessibility_state("id:board-update-toggle-inline").unwrap().expanded, Some(false));
    }
}
