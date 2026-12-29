//! The team's shared `@mention` board: posts rendered through the shared Markdown reader with
//! inline `@mention` chips, cross-pane highlight sync and native `reveal()` jump-to-post, and a
//! caret-aware `@` autocomplete composer with an auto-hiding quick mention strip.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use icebow_proto::{BoardPost, SessionId, TeamMember, TeamMemberState, TeamSnapshot};
use nsh_base::theme;
use nsh_core::{keymap::When, prelude::*};

use super::{BOARD_COLUMN, Entry, dotted, member_display_name, member_state_label};
use crate::{
    host::Host,
    i18n::{Tr, tr, tr_args_string, tr_string},
    keybindings::NavZone,
    stage::Stage,
    ui::{
        ChipSurface, INSTANT, Icon, Ink, NavFocusable, STRONG, Type, brief_text_with_mentions, fingers, focus_ring,
        icon, ink, known_board_handles, label, pressable, stage_scroll, touch_target,
    },
};

const OFFER_LIST_MAX_H: f32 = 236.0;

const BOARD_ENTRY: Entry = Entry {
    asks: "app.sessions_team.post_to_board_session_or_all",
    spoken: "app.sessions_team.post_to_team_board",
    send: "app.sessions_team.post",
    test_ids: ["team-board-input", "team-board-send"],
};

/// Active `@<query>` token right before the caret in the board composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MentionQuery {
    pub from: usize,
    pub to: usize,
    pub query: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MentionKind {
    All,
    Root,
    Member(TeamMemberState),
}

/// One candidate target shown in the Team Board `@` suggestion popover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MentionCandidate {
    pub handle: String,
    pub kind: MentionKind,
    pub subtitle: SharedString,
    pub state_label: SharedString,
    search_haystack: String,
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn utf16_to_byte(text: &str, utf16_offset: usize) -> usize {
    let mut units = 0;
    for (byte_idx, ch) in text.char_indices() {
        if units >= utf16_offset {
            return byte_idx;
        }
        units += ch.len_utf16();
    }
    text.len()
}

/// Infers the UTF-16 caret offset after a single text edit from `old` to `next` using common
/// prefix/suffix bounds, keeping caret tracking accurate even when `on_selection_change` fires
/// before `on_change` or is omitted in headless input tests.
fn edit_caret_utf16(old: &str, next: &str) -> usize {
    let lcp = old
        .char_indices()
        .zip(next.char_indices())
        .take_while(|((_, a), (_, b))| a == b)
        .last()
        .map_or(0, |((idx, ch), _)| idx + ch.len_utf8());
    let old_rem = &old[lcp..];
    let next_rem = &next[lcp..];
    let lcs = old_rem
        .chars()
        .rev()
        .zip(next_rem.chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum::<usize>();
    let caret_byte = next.len().saturating_sub(lcs);
    utf16_len(&next[..caret_byte])
}

/// Detects an active `@<query>` immediately before `caret_byte` in `text` (at start of string or
/// after whitespace / opening punctuation, with no whitespace inside `<query>`).
pub(super) fn at_query_at(text: &str, caret_byte: usize) -> Option<MentionQuery> {
    let end = caret_byte.min(text.len());
    if !text.is_char_boundary(end) {
        return None;
    }
    let prefix = &text[..end];
    let at = prefix.rfind('@')?;
    let before = &prefix[..at];
    let boundary = before
        .chars()
        .next_back()
        .is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\'' | '\u{201c}' | '\u{2018}'));
    if !boundary {
        return None;
    }
    let query = &prefix[at + 1..];
    if query.chars().any(char::is_whitespace) {
        return None;
    }
    Some(MentionQuery { from: at, to: end, query: query.to_owned() })
}

/// Replaces `range` (`from..to` byte offsets) in `draft` with `@handle` (adding a leading space
/// when inserting into text without an active `@`, and a trailing space when not already followed
/// by whitespace). Returns `(next_draft, next_caret_utf16)`.
pub(super) fn insert_mention_at(draft: &str, handle: &str, range: Option<(usize, usize)>) -> (String, usize) {
    let (from, to, replacing_at) = match range {
        Some((from, to))
            if from <= to && to <= draft.len() && draft.is_char_boundary(from) && draft.is_char_boundary(to) =>
        {
            (from, to, true)
        }
        _ => (draft.len(), draft.len(), false),
    };
    let before = &draft[..from];
    let after = &draft[to..];
    let need_lead_space = !replacing_at && !before.is_empty() && !before.ends_with(char::is_whitespace);
    let need_trail_space = !after.starts_with(char::is_whitespace);
    let mut inserted = String::with_capacity(handle.len() + 3);
    if need_lead_space {
        inserted.push(' ');
    }
    inserted.push('@');
    inserted.push_str(handle);
    if need_trail_space {
        inserted.push(' ');
    }
    let mut next = String::with_capacity(before.len() + inserted.len() + after.len());
    next.push_str(before);
    next.push_str(&inserted);
    next.push_str(after);
    // When `after` already starts with a space, advance caret past that space so typing continues smoothly.
    let caret_byte = before.len() + inserted.len() + usize::from(!need_trail_space && after.starts_with(' '));
    let caret_u16 = utf16_len(&next[..caret_byte]);
    (next, caret_u16)
}

fn is_active_target(state: TeamMemberState) -> bool {
    !matches!(state, TeamMemberState::Stopped | TeamMemberState::Failed | TeamMemberState::Unknown)
}

fn is_active_kind(kind: MentionKind) -> bool {
    match kind {
        MentionKind::All | MentionKind::Root => true,
        MentionKind::Member(state) => is_active_target(state),
    }
}

fn member_mention_subtitle(member: &TeamMember) -> String {
    let title = member_display_name(member);
    let shown_title = if title == member.session.0 { "" } else { title.as_str() };
    dotted([
        shown_title,
        member.agent_name.as_str(),
        member.model.as_deref().unwrap_or_default(),
        member.computer.as_str(),
    ])
}

fn build_candidates(snap: &TeamSnapshot) -> Vec<MentionCandidate> {
    // `@all` wakes the root session and every member of the team.
    let total_team = snap.members.len() + 1;
    let all_state = if total_team == 1 {
        tr("app.sessions_team.one_member")
    } else {
        SharedString::from(tr_args_string("app.sessions_team.n_members", &[("n", &total_team)]))
    };

    let lead_label = tr_string("app.sessions_team.lead");
    let root_id_tag = format!("@{}", snap.root.0);
    let root_subtitle = SharedString::from(dotted([&lead_label, snap.title.trim(), &root_id_tag]));
    let root_search = format!("root lead {} {}", snap.root.0, snap.title).to_lowercase();

    let mut items = Vec::with_capacity(snap.members.len() + 2);
    items.push(MentionCandidate {
        handle: "all".to_owned(),
        kind: MentionKind::All,
        subtitle: tr("app.sessions_team.notify_everyone"),
        state_label: all_state,
        search_haystack: "all everyone team".to_owned(),
    });
    items.push(MentionCandidate {
        handle: "root".to_owned(),
        kind: MentionKind::Root,
        subtitle: root_subtitle,
        state_label: SharedString::from(lead_label),
        search_haystack: root_search,
    });
    for member in &snap.members {
        let subtitle = member_mention_subtitle(member);
        let haystack = format!(
            "{} {} {} {} {} {}",
            member.session.0,
            member.title,
            member.agent_name,
            member.model.as_deref().unwrap_or_default(),
            member.computer,
            member.branch.as_deref().unwrap_or_default(),
        )
        .to_lowercase();
        items.push(MentionCandidate {
            handle: member.session.0.clone(),
            kind: MentionKind::Member(member.state),
            subtitle: SharedString::from(subtitle),
            state_label: member_state_label(member.state),
            search_haystack: haystack,
        });
    }
    items
}

fn kind_rank(kind: MentionKind) -> u8 {
    match kind {
        MentionKind::All => 0,
        MentionKind::Root => 1,
        MentionKind::Member(TeamMemberState::NeedsYou) => 2,
        MentionKind::Member(TeamMemberState::Working | TeamMemberState::Starting) => 3,
        MentionKind::Member(TeamMemberState::Waiting) => 4,
        MentionKind::Member(TeamMemberState::Stopped | TeamMemberState::Failed | TeamMemberState::Unknown) => 5,
    }
}

/// Filters and ranks Team Board `@` mention candidates by handle, alias, task title, provider,
/// model, branch, or computer. Exact handle matches come first, followed by active targets (handle
/// prefix -> handle contains -> metadata match), then stopped members so they remain searchable
/// without displacing active teammates.
pub(super) fn filter_mentions(snap: &TeamSnapshot, query: &str) -> Vec<MentionCandidate> {
    let q = query.trim().to_ascii_lowercase();
    let mut matched: Vec<(usize, MentionCandidate)> = build_candidates(snap)
        .into_iter()
        .enumerate()
        .filter(|(_, item)| {
            if q.is_empty() {
                return true;
            }
            item.handle.to_ascii_lowercase().contains(&q) || item.search_haystack.contains(&q)
        })
        .collect();
    matched.sort_by_key(|(idx, item)| {
        let handle_lower = item.handle.to_ascii_lowercase();
        let exact = !q.is_empty() && handle_lower == q;
        let active_tier: u8 = if exact || is_active_kind(item.kind) { 0 } else { 1 };
        let match_rank: u8 = if q.is_empty() || exact {
            0
        } else if handle_lower.starts_with(&q) {
            1
        } else if handle_lower.contains(&q) {
            2
        } else {
            3
        };
        (u8::from(!exact), active_tier, match_rank, kind_rank(item.kind), *idx)
    });
    matched.into_iter().map(|(_, item)| item).collect()
}

fn status_dot(state: TeamMemberState) -> View {
    view().size(px(7.0)).flex_shrink_0().rounded_full().bg(move || match state {
        TeamMemberState::Starting | TeamMemberState::Working => ink(Ink::Live),
        TeamMemberState::NeedsYou => ink(Ink::Attention),
        TeamMemberState::Waiting => theme().muted_foreground.opacity(0.55),
        TeamMemberState::Stopped => ink(Ink::Success),
        TeamMemberState::Failed | TeamMemberState::Unknown => theme().destructive,
    })
}

fn candidate_emblem(kind: MentionKind) -> AnyElement {
    let slot = view().size(px(18.0)).flex_shrink_0().items_center().justify_center();
    match kind {
        MentionKind::All => slot.text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::People, 13.0)).into_element(),
        MentionKind::Root => slot.text_color(crate::ui::paint::LIVE).child(icon(Icon::At, 13.0)).into_element(),
        MentionKind::Member(state) => slot.child(status_dot(state)).into_element(),
    }
}

fn state_label_color(kind: MentionKind) -> AdaptiveColor {
    match kind {
        MentionKind::Member(TeamMemberState::Starting | TeamMemberState::Working) => ink(Ink::Live),
        MentionKind::Member(TeamMemberState::NeedsYou) => ink(Ink::AttentionText),
        MentionKind::Member(TeamMemberState::Failed | TeamMemberState::Unknown) => theme().destructive,
        _ => theme().muted_foreground,
    }
}

/// The team's board. Updates redraw its posts and nothing else, so what the person is typing and
/// how far they have scrolled stay as they are.
pub(super) fn render_board(
    root_host: Host,
    stage: Stage,
    snap: impl Fn() -> TeamSnapshot + Copy + 'static,
    draft: Signal<String>,
    reveal_post: Signal<Option<(u64, u64)>>,
) -> AnyElement {
    let touch = fingers();
    let paused = computed(move || snap().wakes_paused);
    let paused_banner = when(
        move || paused.get(),
        || {
            view()
                .mx_3()
                .mt_2()
                .p_2p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(crate::ui::paint::ATTENTION_WASH)
                .border_1()
                .border_color(|| ink(Ink::Attention).opacity(0.35))
                .child(
                    label(Tr("app.sessions_team.automatic_wakes_paused_at_limit_posting"), Type::Micro)
                        .text_pretty()
                        .text_color(crate::ui::paint::ATTENTION_TEXT),
                )
        },
    );

    let post_refs: Stored<HashMap<u64, ElementRef>> = stored(HashMap::new());
    let posts = computed(move || snap().posts);
    let root_id = computed(move || snap().root);
    let handles = computed(move || known_board_handles(&snap()));
    let chip_layout = ChipSurface::provide();

    // Reveal a jumped-to post using native `ElementRef::reveal()` once the current post list has
    // laid out. Gating on `laid_out_gen == built_gen` guarantees `stage_scroll` and every post row
    // already have layout frames before `reveal()` runs, while `last_revealed_nonce` ensures each
    // Jump request fires once (and repeated Jumps to the same post still re-reveal cleanly).
    let built_gen = stored(0_u64);
    let laid_out_gen = signal(0_u64);
    let last_revealed_nonce = stored(0_u64);
    effect(move || {
        let Some((seq, nonce)) = reveal_post.get() else { return };
        let ready = laid_out_gen.get();
        if ready == 0 || ready != built_gen.with(|g| *g) {
            return;
        }
        if last_revealed_nonce.with(|prev| *prev == nonce) {
            return;
        }
        let Some(target) = post_refs.with(|map| map.get(&seq).copied()) else {
            return;
        };
        if target.node().is_none() {
            return;
        }
        last_revealed_nonce.replace(nonce);
        target.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest).animated(!reduce_motion()));
    });

    let feed = dynamic(move || {
        let posts = posts.get();
        let root = untracked(|| root_id.get());
        let known = untracked(|| handles.get());
        untracked(move || board_posts(&posts, &root, &known, stage, post_refs, built_gen, laid_out_gen))
    });

    // Live caret-aware `@` suggestion state
    let composer_ref = element_ref();
    let input_ref = element_ref();
    let composer_focused = signal(false);
    let composing = signal(false);
    let manual_open = signal(false);
    let dismissed_at: Signal<Option<usize>> = signal(None);
    let caret_utf16: Signal<Option<usize>> = signal(None);
    let has_range_selection = signal(false);
    let selected = signal(0_usize);

    composer_ref.on_focus_in(move || composer_focused.set(true));
    composer_ref.on_focus_out(move || {
        batch(|| {
            composer_focused.set(false);
            manual_open.set(false);
        });
    });

    let current_caret_byte = move |text: &str| match caret_utf16.get_untracked() {
        Some(u16_pos) => utf16_to_byte(text, u16_pos),
        None => text.len(),
    };

    let active_query = computed(move || {
        if !composer_focused.get() || has_range_selection.get() {
            return None;
        }
        let text = draft.get();
        let caret_byte = match caret_utf16.get() {
            Some(u16_pos) => utf16_to_byte(&text, u16_pos),
            None => text.len(),
        };
        if let Some(found) = at_query_at(&text, caret_byte) {
            if dismissed_at.get() == Some(found.from) {
                return None;
            }
            return Some((Some((found.from, found.to)), found.query));
        }
        if manual_open.get() {
            return Some((None, String::new()));
        }
        None
    });

    let offers = computed(move || {
        let Some((_, query)) = active_query.get() else {
            return Vec::new();
        };
        filter_mentions(&snap(), &query)
    });
    let popover_open = computed(move || offers.with(|list| !list.is_empty()));

    effect(move || {
        let len = offers.with(Vec::len);
        if len == 0 || selected.get_untracked() >= len {
            selected.set(0);
        }
    });

    let insert_handle = move |handle: &str, replace_range: Option<(usize, usize)>| {
        let (next, next_caret_u16) = draft.with_untracked(|cur| {
            let range = replace_range.or_else(|| {
                let pos = current_caret_byte(cur);
                (pos < cur.len()).then_some((pos, pos))
            });
            insert_mention_at(cur, handle, range)
        });
        batch(|| {
            draft.set(next);
            caret_utf16.set(Some(next_caret_u16));
            has_range_selection.set(false);
            manual_open.set(false);
            dismissed_at.set(None);
            selected.set(0);
        });
        input_ref.focus();
        let caret = next_caret_u16.min(u32::MAX as usize) as u32;
        input_ref.set_selection(caret, caret);
    };

    let accept_handle = move |handle: &str| {
        let range = active_query.with_untracked(|q| q.as_ref().and_then(|(range, _)| *range));
        insert_handle(handle, range);
    };

    let accept_selected = move || -> bool {
        let idx = selected.get_untracked();
        let chosen = offers.with_untracked(|list| list.get(idx).or_else(|| list.first()).map(|c| c.handle.clone()));
        if let Some(handle) = chosen {
            accept_handle(&handle);
            true
        } else {
            false
        }
    };

    let step_selected = move |delta: isize| {
        let len = offers.with_untracked(Vec::len);
        if len > 0 {
            selected.update(|idx| *idx = (*idx as isize + delta).rem_euclid(len as isize) as usize);
        }
    };

    let dismiss_popover = move || {
        let current_from = active_query.with_untracked(|q| q.as_ref().and_then(|(range, _)| range.map(|(f, _)| f)));
        batch(|| {
            manual_open.set(false);
            dismissed_at.set(current_from);
            selected.set(0);
        });
    };

    // Intercept Up/Down/Tab/Escape while the board composer is focused and suggestions are shown.
    effect(move || {
        if composer_focused.get() && popover_open.get() {
            untracked(|| {
                let takes = KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() };
                let steps = KeyOptions { repeat: true, ..takes };
                on_key_with("up", steps, move |_| step_selected(-1));
                on_key_with("down", steps, move |_| step_selected(1));
                on_key_with("tab", takes, move |_| {
                    accept_selected();
                });
                on_key_with("escape", takes, move |_| dismiss_popover());
            });
        }
    });

    let suggestion_popover = when(
        move || popover_open.get(),
        move || {
            let desktop = !touch;
            let header = view()
                .flex_row()
                .items_center()
                .justify_between()
                .px_2()
                .pt_1()
                .pb_1()
                .child(
                    label(Tr("app.sessions_team.mention_in_board"), Type::Micro)
                        .font_weight(STRONG)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .child(when(
                    move || desktop,
                    || {
                        label(Tr("app.sessions_team.mention_keys_hint"), Type::Micro)
                            .text_color(crate::ui::paint::MUTED_FG)
                    },
                ));

            let rows = each(
                move || offers.get(),
                |item: &MentionCandidate| item.handle.clone(),
                move |item, at| {
                    let handle = item.with_untracked(|c| c.handle.clone());
                    let handle_press = handle.clone();
                    let handle_nav = handle.clone();
                    let test_id = format!("team-mention-offer-{handle}");
                    let is_chosen = move || at.get() == selected.get();
                    let tag = format!("@{handle}");
                    let spoken = move || {
                        item.with(|c| {
                            if c.subtitle.is_empty() {
                                SharedString::from(format!("@{}", c.handle))
                            } else {
                                SharedString::from(format!("@{}, {}", c.handle, c.subtitle))
                            }
                        })
                    };
                    nsh_base::button()
                        .test_id(&test_id)
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py(px(if touch { 8.0 } else { 5.5 }))
                        .min_h(px(if touch { touch_target() } else { 28.0 }))
                        .rounded(crate::ui::paint::CORNER_SM)
                        .role(AccessibilityRole::Option)
                        .selected(is_chosen)
                        .transition_colors()
                        .duration(INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(crate::ui::paint::MUTED))
                        .style_when(is_chosen, |s| s.bg(crate::ui::paint::SELECTION))
                        .focus_visible(focus_ring)
                        .accessibility_label(move || Some(spoken()))
                        .on_mouse_enter(move |_: &MouseEvent| selected.set(at.get_untracked()))
                        .on_press(move || accept_handle(&handle_press))
                        .nav_focus_scoped(NavZone::Stage, 4, 10, false, move || {
                            accept_handle(&handle_nav);
                            true
                        })
                        .child(dynamic(move || {
                            let kind = item.with(|c| c.kind);
                            untracked(move || candidate_emblem(kind))
                        }))
                        .child(
                            label(tag, Type::Step)
                                .font_weight(STRONG)
                                .number_of_lines(1)
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::FOREGROUND),
                        )
                        .child(when(
                            move || item.with(|c| !c.subtitle.is_empty()),
                            move || {
                                label(move || item.with(|c| c.subtitle.clone()), Type::Micro)
                                    .number_of_lines(1)
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_color(crate::ui::paint::MUTED_FG)
                            },
                        ))
                        .child(when(
                            move || item.with(|c| !c.state_label.is_empty()),
                            move || {
                                label(move || item.with(|c| c.state_label.clone()), Type::Micro)
                                    .number_of_lines(1)
                                    .flex_shrink_0()
                                    .text_color(move || state_label_color(item.with(|c| c.kind)))
                            },
                        ))
                },
            );

            view()
                .test_id("team-board-mentions-popover")
                .focusable(false)
                .role(AccessibilityRole::Listbox)
                .rounded(crate::ui::paint::CORNER_LG)
                .bg(crate::ui::paint::POPOVER)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .p_1()
                .child(header)
                .child(
                    scroll()
                        .max_h(px(OFFER_LIST_MAX_H))
                        .keyboard_taps(KeyboardTaps::Always)
                        .label(Tr("app.sessions_team.mention_in_board"))
                        .child(view().gap_0p5().child(rows)),
                )
        },
    );

    // Quick-mention chips auto-hide while `@` suggestions are open so there are never two lists.
    let quick_targets = computed(move || {
        let mut items: Vec<(String, Option<TeamMemberState>)> =
            vec![("all".to_owned(), None), ("root".to_owned(), None)];
        items.extend(
            snap().members.into_iter().filter(|m| is_active_target(m.state)).map(|m| (m.session.0, Some(m.state))),
        );
        items
    });

    let quick_strip = when(
        move || !popover_open.get(),
        move || {
            let chips = each(
                move || quick_targets.get(),
                |(handle, _): &(String, Option<TeamMemberState>)| handle.clone(),
                move |entry, _| {
                    let (handle, state) = entry.get_untracked();
                    let tag = format!("@{handle}");
                    let is_root = handle == "root";
                    let insert_name = handle.clone();
                    pressable()
                        .test_id(&format!("team-quick-mention-{handle}"))
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py(px(if touch { 5.0 } else { 2.0 }))
                        .rounded(crate::ui::paint::CORNER_SM)
                        .bg(crate::ui::paint::MUTED)
                        .transition_colors()
                        .duration(INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(crate::ui::paint::SELECTION))
                        .on_press(move || insert_handle(&insert_name, None))
                        .child(state.map(status_dot))
                        .child(label(tag, Type::Micro).text_color(crate::ui::paint::FOREGROUND))
                        .child(is_root.then(|| {
                            label(Tr("app.sessions_team.lead"), Type::Micro).text_color(crate::ui::paint::MUTED_FG)
                        }))
                },
            );
            view().test_id("team-board-quick-strip").focusable(false).flex_row().flex_wrap().gap_1().child(chips)
        },
    );

    let send_post = move || {
        let body = draft.get_untracked().trim().to_owned();
        if body.is_empty() {
            return;
        }
        if !untracked(|| root_host.connected()) {
            root_host.say(tr_string("i18n_fixes.offline_keep_draft"));
            return;
        }
        batch(|| {
            draft.set(String::new());
            caret_utf16.set(Some(0));
            has_range_selection.set(false);
            manual_open.set(false);
            dismissed_at.set(None);
            selected.set(0);
        });
        root_host.board_post(&untracked(snap).root, body);
    };

    let toggle_at_picker = move || {
        if popover_open.get_untracked() {
            dismiss_popover();
        } else {
            batch(|| {
                composer_focused.set(true);
                dismissed_at.set(None);
                manual_open.set(true);
                selected.set(0);
            });
        }
        input_ref.focus();
    };

    let at_trigger = nsh_base::button()
        .test_id("team-board-at-trigger")
        .focusable(false)
        .size(px(if touch { 30.0 } else { 24.0 }))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .selected(move || popover_open.get())
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .style_when(
            move || popover_open.get(),
            |s| s.bg(crate::ui::paint::SELECTION).text_color(crate::ui::paint::LIVE),
        )
        .style_when(move || !popover_open.get(), |s| s.text_color(crate::ui::paint::MUTED_FG))
        .hover(|s| s.bg(crate::ui::paint::SELECTION).text_color(crate::ui::paint::LIVE))
        .focus_visible(focus_ring)
        .accessibility_label(|| Some(tr("app.sessions_team.mention_member")))
        .on_press(toggle_at_picker)
        .nav_focus_scoped(NavZone::Stage, 4, 5, false, move || {
            toggle_at_picker();
            true
        })
        .child(icon(Icon::At, 13.5));

    let entry_field = BOARD_ENTRY.field_with(draft, send_post, Some(at_trigger), |field| {
        field
            .element_ref(&input_ref)
            .submit_behavior(SubmitBehavior::Submit)
            .on_composition_change(move |comp: &Composition| composing.set(comp.composing))
            .on_focus(move || composer_focused.set(true))
            .on_selection_change(move |selection: &Selection| {
                let ranged = selection.start != selection.end;
                batch(|| {
                    has_range_selection.set(ranged);
                    if !ranged {
                        caret_utf16.set(Some(selection.start as usize));
                    }
                });
            })
            .on_change(move |v: &str| {
                let next_caret_u16 = draft.with_untracked(|old| edit_caret_utf16(old, v));
                let next_caret_byte = utf16_to_byte(v, next_caret_u16);
                let next_from = at_query_at(v, next_caret_byte).map(|q| q.from);
                let keep_dismissed = dismissed_at.get_untracked().is_some_and(|at| next_from == Some(at));
                batch(|| {
                    composer_focused.set(true);
                    draft.set(v.to_owned());
                    caret_utf16.set(Some(next_caret_u16));
                    has_range_selection.set(false);
                    manual_open.set(false);
                    if !keep_dismissed {
                        dismissed_at.set(None);
                    }
                    selected.set(0);
                });
            })
            .on_key_press(move |key: &str| {
                if composing.get_untracked() || !popover_open.get_untracked() {
                    return;
                }
                if key == "Escape" {
                    dismiss_popover();
                }
            })
            .on_submit(move |_: &str| {
                if composing.get_untracked() {
                    return;
                }
                if popover_open.get_untracked() && accept_selected() {
                    return;
                }
                send_post();
            })
    });

    let composer = view()
        .element_ref(&composer_ref)
        .border_t(px(0.5))
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::BACKGROUND)
        .items_center()
        .child(
            view()
                .w_full()
                .max_w(px(BOARD_COLUMN))
                .p_2p5()
                .gap_1p5()
                .child(suggestion_popover)
                .child(quick_strip)
                .child(entry_field),
        );

    view()
        .flex_1()
        .min_h(px(0.0))
        .test_id("team-board")
        .child(paused_banner)
        .child(
            stage_scroll()
                .on_mouse_up(move |_: &MouseEvent| input_ref.blur())
                .child(view().on_layout(chip_layout).child(feed)),
        )
        .child(composer)
        .into_element()
}

fn board_posts(
    posts: &[BoardPost],
    root: &SessionId,
    known_handles: &[String],
    stage: Stage,
    post_refs: Stored<HashMap<u64, ElementRef>>,
    built_gen: Stored<u64>,
    laid_out_gen: Signal<u64>,
) -> AnyElement {
    let mut refs_map = HashMap::with_capacity(posts.len());
    let shared_handles = Rc::new(known_handles.to_vec());

    let post_views: Vec<AnyElement> = posts
        .iter()
        .map(|post: &BoardPost| {
            let seq = post.seq;
            let row_ref = element_ref();
            refs_map.insert(seq, row_ref);

            let is_user = post.author == "user";
            let is_system = post.author == "system";
            let author_label: SharedString = if is_user {
                tr("app.sessions_team.you")
            } else if is_system {
                tr("app.sessions_team.host")
            } else if !post.author_title.trim().is_empty() {
                format!("{} (@{})", post.author_title.trim(), post.author).into()
            } else {
                format!("@{}", post.author).into()
            };

            let body = SharedString::from(post.body.clone());
            let handles = Rc::clone(&shared_handles);
            let root_for_border = root.clone();
            let root_for_enter = root.clone();
            let root_for_leave = root.clone();
            view()
                .element_ref(&row_ref)
                .test_id(&format!("team-board-post-{seq}"))
                .p_2p5()
                .rounded(crate::ui::paint::CORNER_MD)
                .bg(move || {
                    if is_system {
                        ink(Ink::AttentionWash)
                    } else if is_user {
                        ink(Ink::Selection)
                    } else {
                        theme().card
                    }
                })
                .border_1()
                .border_color(move || {
                    if stage.flashed_team_post(&root_for_border) == Some(seq) {
                        ink(Ink::Live)
                    } else if stage.hovered_team_post(&root_for_border) == Some(seq) {
                        ink(Ink::Live).opacity(0.6)
                    } else {
                        theme().border.opacity(0.8)
                    }
                })
                .transition_colors()
                .duration(INSTANT)
                .ease_out()
                .gap_1()
                .on_mouse_enter(move |_: &MouseEvent| {
                    stage.set_hovered_team_post(Some((root_for_enter.clone(), seq)));
                })
                .on_mouse_leave(move |_: &MouseEvent| {
                    if stage.hovered_team_post(&root_for_leave) == Some(seq) {
                        stage.set_hovered_team_post(None);
                    }
                })
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(
                            label(author_label, Type::Micro)
                                .font_weight(STRONG)
                                .text_color(crate::ui::paint::FOREGROUND),
                        )
                        .child(view().flex_1().min_w(px(0.0)))
                        .child(
                            label(format!("#{seq}"), Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG),
                        ),
                )
                .child(brief_text_with_mentions(move || body.clone(), move || (*handles).clone(), Type::Meta))
                .into_element()
        })
        .collect();

    post_refs.replace(refs_map);
    let current_gen = built_gen.with(|g| {
        *g = g.wrapping_add(1);
        *g
    });
    let reported = Cell::new(false);

    if post_views.is_empty() {
        view()
            .p_4()
            .items_center()
            .child(
                label(Tr("app.sessions_team.team_board_is_empty_turn_reports_mention"), Type::Meta)
                    .text_pretty()
                    .text_color(crate::ui::paint::MUTED_FG),
            )
            .into_element()
    } else {
        view()
            .items_center()
            .child(
                view()
                    .w_full()
                    .max_w(px(BOARD_COLUMN))
                    .p_3()
                    .gap_2()
                    .on_layout(move |_: &Bounds<Points>| {
                        if !reported.replace(true) {
                            laid_out_gen.set(current_gen);
                        }
                    })
                    .children(post_views),
            )
            .into_element()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use nsh_base::input;
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    use super::*;
    use crate::desk::Desk;
    use crate::screens::sessions::team::tests::sample_snapshot;

    #[test]
    fn at_query_at_matches_mid_draft_and_ignores_emails() {
        assert_eq!(at_query_at("@ro", 3), Some(MentionQuery { from: 0, to: 3, query: "ro".into() }));
        assert_eq!(at_query_at("Ask @ro about tests", 7), Some(MentionQuery { from: 4, to: 7, query: "ro".into() }));
        assert_eq!(at_query_at("(@all", 5), Some(MentionQuery { from: 1, to: 5, query: "all".into() }));
        assert_eq!(at_query_at("user@example.com", 16), None);
        assert_eq!(at_query_at("@root done", 10), None);
    }

    #[test]
    fn insert_mention_replaces_mid_draft_without_doubling_spaces() {
        assert_eq!(insert_mention_at("@ro", "root", Some((0, 3))), ("@root ".into(), 6));
        assert_eq!(
            insert_mention_at("Ask @ro about tests", "root", Some((4, 7))),
            ("Ask @root about tests".into(), 10)
        );
        assert_eq!(insert_mention_at("Hello", "all", None), ("Hello @all ".into(), 11));
        assert_eq!(insert_mention_at("", "root", None), ("@root ".into(), 6));
    }

    #[test]
    fn filter_mentions_ranks_active_metadata_match_above_stopped_handle_match() {
        let mut snap = sample_snapshot();
        // Stopped member whose handle contains "fe", vs active member whose title mentions "fe"
        snap.members[0].state = TeamMemberState::Stopped;
        snap.members[1].title = "FE benchmark runner".into();

        let ro = filter_mentions(&snap, "ro");
        assert_eq!(ro.first().map(|c| c.handle.as_str()), Some("root"));

        let fe = filter_mentions(&snap, "fe");
        assert_eq!(fe[0].handle, "w-gpu", "active member matching title ranks ahead of stopped handle substring");
        assert_eq!(fe[1].handle, "w-fe", "stopped member stays searchable below active matches");

        // Exact handle match on a stopped member still ranks first.
        let exact = filter_mentions(&snap, "w-fe");
        assert_eq!(exact[0].handle, "w-fe");

        // `@all` reports total team count (root + members) rather than only active members.
        let all = filter_mentions(&snap, "");
        assert_eq!(all[0].handle, "all");
        assert_eq!(all[0].state_label.as_ref(), "3 members");
    }

    #[test]
    fn board_composer_handles_suggestions_esc_persistence_click_away_and_tab() {
        #[component]
        fn BoardSuggestHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-team-board-suggest-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            let draft = signal(String::new());
            let reveal_post = signal(None);
            let snap = stored(sample_snapshot());
            let draft_echo = move || SharedString::from(format!("draft:[{}]", draft.get()));
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(label(draft_echo, Type::Micro).test_id("draft-echo"))
                            .child(input().test_id("outside-input").w(px(120.0)).h(px(24.0)))
                            .child(nsh_base::button().test_id("outside-button").child(text("outside"))),
                    )
                    .child(render_board(host, desk.stage(), move || snap.get(), draft, reveal_post))
            })
        }

        let mut config = EngineConfig::new(Root::of::<BoardSuggestHarness>());
        config.environment.os = Os::MacOs;
        config.environment.idiom = Idiom::Desktop;
        config.viewport = ViewportSize::new(Points(480.0), Points(680.0));
        let mut app = Headless::start(config).unwrap();

        // Quick strip visible at rest; popover closed.
        app.wait_for("id:team-board-quick-strip").unwrap();
        assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);

        // Typing `@ro` opens suggestions, auto-hides quick strip, and highlights `@root`.
        app.type_text("id:team-board-input", "@ro").unwrap();
        app.wait_for("id:team-board-mentions-popover").unwrap();
        app.wait_for("id:team-mention-offer-root").unwrap();
        assert_eq!(app.screen().count("id:team-board-quick-strip").unwrap(), 0);

        // Focusing another input blurs the composer, closing the popover and restoring the quick strip.
        app.type_text("id:outside-input", "").unwrap();
        app.wait_for("id:team-board-quick-strip").unwrap();
        assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);

        // Re-focusing reopens suggestions, and clicking an outside button blurs & restores the quick strip.
        app.type_text("id:team-board-input", "").unwrap();
        app.wait_for("id:team-mention-offer-root").unwrap();
        app.press("id:outside-button").unwrap();
        app.wait_for("id:team-board-quick-strip").unwrap();
        assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);

        // Clicking `@` trigger opens suggestions, clicking it again toggles closed cleanly, and
        // clicking `@root` replaces `@ro` with `@root ` without blurring before press completes.
        app.press("id:team-board-at-trigger").unwrap();
        app.wait_for("id:team-mention-offer-root").unwrap();
        app.press("id:team-board-at-trigger").unwrap();
        app.wait_for("id:team-board-quick-strip").unwrap();
        assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);
        app.press("id:team-board-at-trigger").unwrap();
        app.wait_for("id:team-mention-offer-root").unwrap();
        app.press("id:team-mention-offer-root").unwrap();
        app.wait_for("text:draft:[@root ]").unwrap();
        app.wait_for("id:team-board-quick-strip").unwrap();

        // Pressing Esc dismisses the popover and stays dismissed while editing the SAME `@token`.
        app.type_text("id:team-board-input", "@w-f").unwrap();
        app.wait_for("id:team-mention-offer-w-fe").unwrap();
        app.press_key("escape").unwrap();
        assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);
        app.type_text("id:team-board-input", "e").unwrap();
        app.wait_for("text:draft:[@root @w-fe]").unwrap();
        assert_eq!(
            app.screen().count("id:team-board-mentions-popover").unwrap(),
            0,
            "Esc must stay dismissed while continuing the same @token"
        );

        // Starting a NEW `@` token after a space reopens suggestions and Tab completes it.
        app.type_text("id:team-board-input", " @w-g").unwrap();
        app.wait_for("id:team-mention-offer-w-gpu").unwrap();
        app.press_key("tab").unwrap();
        app.wait_for("text:draft:[@root @w-fe @w-gpu ]").unwrap();
        assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);
    }

    #[test]
    fn jump_reveals_post_repeatedly_and_never_replays_after_remount() {
        use crate::screens::sessions::team::{TeamSurface, tests::sample_snapshot};
        use crate::screens::{github, sessions::inbox::gone};
        use crate::stage::{Presentation, Surface, SurfaceContext, SurfaceId};
        use crate::ui::LineField;
        use icebow_client::Update;
        use icebow_proto::{SessionState, SessionSummary, SessionTeam};

        #[component]
        fn StageBridgeHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-team-board-bridge-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            let summary = |id: &str, is_root| SessionSummary {
                state: SessionState::Running,
                turns: 2,
                team: Some(SessionTeam {
                    root: SessionId("w-root".into()),
                    root_host: None,
                    root_computer: None,
                    is_root,
                    working: 1,
                    waiting: 0,
                    needs_you: 1,
                    total_members: 2,
                    has_tasks: false,
                    planned: false,
                }),
                ..gone(&SessionId(id.into()))
            };
            let mut snap = sample_snapshot();
            snap.posts = (1..=25)
                .map(|seq| BoardPost {
                    seq,
                    author: "w-fe".into(),
                    author_title: "Frontend panel".into(),
                    mentions: Vec::new(),
                    body: format!("Board post #{seq} with enough detail to fill vertical space cleanly.\nLine two."),
                    at_ms: seq * 100,
                })
                .collect();
            host.hear_for_test(Update::SupportsBoard(true));
            host.hear_for_test(Update::Sessions(vec![summary("w-root", true), summary("w-fe", false)]));
            host.hear_for_test(Update::Team(Box::new(snap)));
            host.open(&SessionId("w-root".into()));

            let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
            let stage = desk.stage();
            stage.register(TeamSurface::new(desk, gh));
            stage.open(SurfaceId::team());

            let remount_gen = signal(0_u32);
            let ctx = SurfaceContext {
                stage,
                presentation: computed(|| Presentation::Docked),
                active: computed(|| true),
                in_switcher: computed(|| false),
                field: LineField::default(),
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let root_status = SessionId("w-root".into());
                let beside_label = move || {
                    SharedString::from(format!(
                        "beside:{} flashed:{:?}",
                        stage.is_team_board_beside(&root_status),
                        stage.flashed_team_post(&root_status)
                    ))
                };
                let root_jump = SessionId("w-root".into());
                view()
                    .flex_1()
                    .child(
                        view()
                            .flex_row()
                            .gap_2()
                            .child(label(beside_label, Type::Micro).test_id("bridge-status"))
                            .child(
                                nsh_base::button()
                                    .test_id("jump-post-22")
                                    .on_press(move || stage.open_team_board_post(root_jump.clone(), 22))
                                    .child(text("jump22")),
                            )
                            .child(
                                nsh_base::button()
                                    .test_id("remount-surface")
                                    .on_press(move || remount_gen.update(|g| *g += 1))
                                    .child(text("remount")),
                            ),
                    )
                    .child(dynamic(move || {
                        let _ = remount_gen.get();
                        untracked(|| TeamSurface::new(desk, gh).body(ctx))
                    }))
            })
        }

        let mut config = EngineConfig::new(Root::of::<StageBridgeHarness>());
        config.environment.os = Os::MacOs;
        config.environment.idiom = Idiom::Desktop;
        config.viewport = ViewportSize::new(Points(1200.0), Points(520.0));
        let mut app = Headless::start(config).unwrap();

        // Starts on Roster tab -> beside is false.
        app.wait_for("id:team-roster").unwrap();
        app.wait_for("text:beside:false flashed:None").unwrap();

        // First jump switches to Board tab, flashes #22, and reveals #22 inside the visible board.
        app.press("id:jump-post-22").unwrap();
        app.wait_for("id:team-board").unwrap();
        app.wait_for("text:beside:true flashed:Some(22)").unwrap();
        let post_in_board = |screen: &nsh_testing::Screen| {
            let Some(board) = screen.layout("id:team-board").ok().flatten() else { return false };
            let Some(post) = screen.layout("id:team-board-post-22").ok().flatten() else { return false };
            post.bounds.origin.y.0 >= board.bounds.origin.y.0 - 1.0
                && post.bounds.origin.y.0 + post.bounds.size.height.0
                    <= board.bounds.origin.y.0 + board.bounds.size.height.0 + 1.0
        };
        app.wait_until("post #22 revealed inside team board", Duration::from_secs(2), post_in_board).unwrap();

        // Pressing Jump a second time on #22 keeps #22 in view instead of scrolling back to top.
        app.press("id:jump-post-22").unwrap();
        app.wait(Duration::from_millis(60)).unwrap();
        let board_bounds = app.screen().layout("id:team-board").unwrap().unwrap().bounds;
        let post_after_second = app.screen().layout("id:team-board-post-22").unwrap().unwrap().bounds;
        assert!(
            post_in_board(app.screen()),
            "second jump must keep post #22 in view: post={post_after_second:?} board={board_bounds:?}"
        );

        // Remounting TeamSurface (as when closing & reopening Stage) must NOT replay the old jump.
        app.press("id:remount-surface").unwrap();
        app.wait_for("id:team-roster").unwrap();
        app.wait_for("text:beside:false flashed:Some(22)").unwrap();
    }
}
