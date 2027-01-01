//! Caret-aware `@mention` autocomplete, auto-hiding quick mention strip, and frosted multiline
//! composer overlay for the Team Board.

use icebow_proto::{TeamMember, TeamMemberState, TeamSnapshot, parse_board_mentions};
use nsh_base::theme;
use nsh_core::{keymap::When, prelude::*};

use super::{
    super::{BOARD_COLUMN, Entry, dotted, frosted_composer_dock, member_display_name, member_state_label},
    BoardFilter, short_member_label,
};
use crate::{
    host::Host,
    i18n::{Tr, tr, tr_args_string, tr_string},
    keybindings::NavZone,
    ui::{
        INSTANT, Icon, Ink, NavFocusable, STRONG, Type, fingers, focus_ring, icon, ink, label, mono, press_scale,
        pressable, touch_hit_slop, touch_target,
    },
};

const OFFER_LIST_MAX_H: f32 = 236.0;

const BOARD_ENTRY: Entry = Entry {
    asks: "app.sessions_team.post_to_board_session_or_all",
    spoken: "app.sessions_team.post_to_team_board",
    send: "app.sessions_team.post",
    lead_icon: None,
    send_icon: Some(Icon::Send),
    multiline: true,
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

#[derive(Clone, PartialEq, Eq)]
struct MentionChipTarget {
    id: String,
    name: SharedString,
    sub: Option<SharedString>,
    state: Option<TeamMemberState>,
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
    view().size(px(7.0)).flex_shrink_0().rounded_full().accessibility_elements_hidden(true).bg(move || match state {
        TeamMemberState::Starting | TeamMemberState::Working => ink(Ink::Live),
        TeamMemberState::NeedsYou => ink(Ink::Attention),
        TeamMemberState::Waiting => theme().muted_foreground.opacity(0.55),
        TeamMemberState::Stopped => ink(Ink::Success),
        TeamMemberState::Failed | TeamMemberState::Unknown => theme().destructive,
    })
}

fn candidate_emblem(kind: MentionKind) -> AnyElement {
    let slot =
        view().size(px(18.0)).flex_shrink_0().items_center().justify_center().accessibility_elements_hidden(true);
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

/// Builds the overlaid frosted Board composer (floating `@` suggestion popover + auto-hiding
/// quick-mention strip + multiline input with `@` trigger) and returns
/// `(overlay, input_ref, popover_open)`.
pub(super) fn board_composer(
    root_host: Host,
    draft: Signal<String>,
    filter: Signal<BoardFilter>,
    composer_h: Signal<f32>,
    snap: impl Fn() -> TeamSnapshot + Copy + 'static,
    on_posted: impl Fn() + Copy + 'static,
) -> (View, ElementRef, Memo<bool>) {
    let touch = fingers();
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

            view().w_full().max_w(px(BOARD_COLUMN)).px_3p5().pb_1p5().child(
                view()
                    .test_id("team-board-mentions-popover")
                    .focusable(false)
                    .role(AccessibilityRole::Listbox)
                    .rounded(crate::ui::paint::CORNER_LG)
                    .bg(crate::ui::paint::POPOVER)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .shadow_md()
                    .p_1()
                    .child(header)
                    .child(
                        scroll()
                            .max_h(px(OFFER_LIST_MAX_H))
                            .keyboard_taps(KeyboardTaps::Always)
                            .label(Tr("app.sessions_team.mention_in_board"))
                            .child(view().gap_0p5().child(rows)),
                    ),
            )
        },
    );

    // Quick-mention chips auto-hide while `@` suggestions are open so there are never two lists.
    let mention_targets = computed(move || {
        let team = snap();
        let mut targets = vec![
            MentionChipTarget { id: "all".into(), name: SharedString::from("@all"), sub: None, state: None },
            MentionChipTarget {
                id: "root".into(),
                name: tr("app.sessions_team.lead"),
                sub: Some(SharedString::from("@root")),
                state: None,
            },
        ];
        for member in team.members.into_iter().filter(|m| is_active_target(m.state)) {
            let id = member.session.0.clone();
            let short = short_member_label(&member);
            targets.push(MentionChipTarget {
                sub: Some(SharedString::from(format!("@{id}"))),
                id,
                name: SharedString::from(short),
                state: Some(member.state),
            });
        }
        targets
    });

    let drafted_mentions = computed(move || parse_board_mentions(&draft.get()));
    let chip_h = if touch { 30.0 } else { 23.0 };
    let chip_slop = touch_hit_slop(chip_h);

    let quick_strip = when(
        move || !popover_open.get(),
        move || {
            let chips = each(
                move || mention_targets.get(),
                |target: &MentionChipTarget| target.id.clone(),
                move |target, _| {
                    let id = target.with_untracked(|t| t.id.clone());
                    let insert_id = id.clone();
                    let picked_memo = computed(move || {
                        drafted_mentions.with(|list| list.iter().any(|m| m.eq_ignore_ascii_case(&id)))
                    });
                    let picked = move || picked_memo.get();
                    let scale = press_scale(false);
                    let has_dot = target.with_untracked(|t| t.state.is_some());
                    let dot = has_dot.then(|| {
                        let color = move || match target.with(|t| t.state) {
                            Some(TeamMemberState::Starting | TeamMemberState::Working) => ink(Ink::Live),
                            Some(TeamMemberState::NeedsYou) => ink(Ink::Attention),
                            _ => theme().muted_foreground.opacity(0.45),
                        };
                        view()
                            .size(px(5.5))
                            .rounded_full()
                            .flex_shrink_0()
                            .accessibility_elements_hidden(true)
                            .bg(color)
                    });
                    let sub = target.with_untracked(|t| t.sub.clone()).map(|handle| {
                        mono(handle, Type::Micro).number_of_lines(1).opacity(0.75).style_with(move |s| {
                            if picked() {
                                s.text_color(crate::ui::paint::LIVE)
                            } else {
                                s.text_color(crate::ui::paint::MUTED_FG)
                            }
                        })
                    });
                    let name = move || target.with(|t| t.name.clone());
                    let spoken = move || {
                        let t = target.get();
                        let base = match t.sub {
                            Some(sub) => format!("{} {sub}", t.name),
                            None => t.name.to_string(),
                        };
                        match t.state {
                            Some(state) => SharedString::from(format!("{base}, {}", member_state_label(state))),
                            None => SharedString::from(base),
                        }
                    };
                    pressable()
                        .test_id(&format!("team-quick-mention-{insert_id}"))
                        .flex_row()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .h(px(chip_h))
                        .when(!is_desktop(), |b| b.min_w(px(touch_target())).hit_slop(chip_slop))
                        .px_2()
                        .rounded(px(6.0))
                        .border(px(0.5))
                        .transition_all()
                        .duration(INSTANT)
                        .ease_out()
                        .active(move |s| s.scale(scale))
                        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                        .style_with(move |s| {
                            if picked() {
                                s.bg(crate::ui::paint::LIVE_WASH)
                                    .border_color(|| ink(Ink::Live).opacity(0.32))
                                    .text_color(crate::ui::paint::LIVE)
                            } else {
                                s.bg(crate::ui::paint::CARD)
                                    .border_color(crate::ui::paint::BORDER)
                                    .text_color(crate::ui::paint::MUTED_FG)
                            }
                        })
                        .selected(picked)
                        .accessibility_label(move || Some(spoken()))
                        .on_press(move || insert_handle(&insert_id, None))
                        .child(dot)
                        .child(label(name, Type::Micro).font_weight(FontWeight::MEDIUM).number_of_lines(1))
                        .child(sub)
                },
            );
            scroll()
                .test_id("team-board-quick-strip")
                .horizontal()
                .bounces(false)
                .scrollbar(false)
                .fading_edge_length(|| nsh_core::FadingEdge::both(px(14.0)))
                .w_full()
                .max_w(relative(1.0))
                .flex_shrink_0()
                .child(view().focusable(false).flex_row().items_center().gap_1().child(chips))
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
        // If the Mentions filter is active and the new post has no mentions, reveal All so the
        // user's own post doesn't seem to disappear right after posting.
        if filter.get_untracked() == BoardFilter::Mentions && parse_board_mentions(&body).is_empty() {
            filter.set(BoardFilter::All);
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
        on_posted();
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

    let at_size = if touch { 30.0 } else { 24.0 };
    let at_slop = touch_hit_slop(at_size);
    let at_trigger = nsh_base::button()
        .test_id("team-board-at-trigger")
        .focusable(false)
        .size(px(at_size))
        .when(!is_desktop(), |b| b.hit_slop(at_slop))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .selected(move || popover_open.get())
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .style_when(
            move || popover_open.get(),
            |s| s.bg(crate::ui::paint::LIVE_WASH).text_color(crate::ui::paint::LIVE),
        )
        .style_when(move || !popover_open.get(), |s| s.text_color(crate::ui::paint::MUTED_FG))
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::LIVE))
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

    let dock = frosted_composer_dock(view().gap_1p5().child(quick_strip).child(entry_field)).w_full().on_layout(
        move |bounds: &Bounds<Points>| {
            let h = bounds.size.height.0;
            if h > 0.0 && (composer_h.get_untracked() - h).abs() > 0.5 {
                composer_h.set(h);
            }
        },
    );

    let overlay = view()
        .element_ref(&composer_ref)
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .items_center()
        .child(suggestion_popover)
        .child(dock);
    (overlay, input_ref, popover_open)
}
