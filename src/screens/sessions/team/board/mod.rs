//! The team's shared `@mention` board: filterable chronological posts keyed by sequence number,
//! card-scaled Markdown with inline `@mention` chips, measured collapsible long briefs, live
//! relative timestamps, cross-pane hover/flash sync and native `reveal()` jump-to-post, author
//! and `@mention` routing (including member-specific `@parent`), and a frosted multiline composer
//! with caret-aware `@` suggestions.

use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
    time::Duration,
};

use icebow_proto::{BoardPost, HostId, SessionId, TeamMember, TeamMemberState, TeamSnapshot, parse_board_mentions};
use nsh_base::theme;
use nsh_core::{FadingEdge, prelude::*};

use super::{BOARD_COLUMN, FocusedMember, Panel, PillTone, member_display_name, pill_chip, unread_team};
use crate::{
    i18n::{Tr, tr, tr_args, tr_args_string},
    keybindings::{NavZone, PaneActive},
    stage::Stage,
    timeline::{HostClock, ago},
    ui::{
        ChipSurface, INSTANT, Icon, Ink, NavFocusable, Reading, STRONG, Type, brief_text_with_mentions, fingers, icon,
        icon_of, ink, known_board_handles, label, line_arrives, mono, pressable, scroll_to_latest_button, segment_tab,
        segment_track, touch_hit_slop, touch_target,
    },
};

mod composer;
#[cfg(test)]
mod tests;

/// Maximum rendered height of a collapsed long board post before its bottom fade.
const BOARD_FOLDED: f32 = 204.0;
/// Extra height over [`BOARD_FOLDED`] required before collapsing is worthwhile.
const BOARD_FOLD_SPARES: f32 = 56.0;
/// Pre-layout estimate thresholds (character count so CJK and ASCII are weighted fairly).
const LONG_POST_CHARS: usize = 420;
const LONG_POST_LINES: usize = 10;
/// How often Board relative timestamps (`Just now`, `1 min ago`, …) tick while visible.
const BOARD_TIME_TICK: Duration = Duration::from_secs(30);
/// Default bottom clearance reserved under the scroll content before the composer reports its height.
const INITIAL_COMPOSER_CLEARANCE: f32 = 88.0;

/// Filter applied to the team's Board feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum BoardFilter {
    #[default]
    All,
    Mentions,
}

impl BoardFilter {
    pub fn shows(self, post: &BoardPost) -> bool {
        match self {
            Self::All => true,
            Self::Mentions => !post.mentions.is_empty(),
        }
    }
}

/// The team's shared board view and interactive composer.
#[derive(Clone, Copy)]
pub(super) struct Board {
    pub panel: Panel,
    pub stage: Stage,
    pub draft: Signal<String>,
    pub filter: Signal<BoardFilter>,
    pub expanded: Signal<BTreeSet<u64>>,
    pub long_posts: Signal<BTreeSet<u64>>,
    pub reveal_post: Signal<Option<(u64, u64)>>,
}

/// Approximate visual line count of a board post (accounting for long wrapped paragraphs) for the
/// `Show full post · N lines` affordance.
pub(super) fn post_line_count(body: &str) -> usize {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return 0;
    }
    trimmed
        .lines()
        .map(|line| {
            let chars = line.trim().chars().count();
            chars.div_ceil(76).max(1)
        })
        .sum()
}

/// Pre-layout heuristic (character-based, not UTF-8 byte length) for whether a post starts folded.
pub(super) fn is_long_post(body: &str) -> bool {
    body.chars().count() > LONG_POST_CHARS || post_line_count(body) > LONG_POST_LINES
}

/// Short single-line title for a member chip in the composer mention bar and routing pills.
pub(super) fn short_member_label(member: &TeamMember) -> String {
    const MAX_CHARS: usize = 22;
    let title = member_display_name(member);
    let mut chars = title.chars();
    let head: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() { format!("{}\u{2026}", head.trim_end()) } else { head }
}

/// Stable member identity fields needed by Board cards. Deliberately excludes fast-changing
/// `state`, `activity`, and `tasks` so member progress ticks never rebuild Board posts.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BoardMember {
    session: SessionId,
    parent: Option<SessionId>,
    title: String,
    short_title: String,
    agent_name: String,
    host: Option<HostId>,
}

impl BoardMember {
    fn of(member: &TeamMember) -> Self {
        Self {
            session: member.session.clone(),
            parent: member.parent.clone(),
            title: member_display_name(member),
            short_title: short_member_label(member),
            agent_name: member.agent_name.clone(),
            host: member.host.clone(),
        }
    }

    fn focused(&self) -> FocusedMember {
        FocusedMember { session: self.session.clone(), title: self.title.clone(), host: self.host.clone() }
    }

    fn resolve_parent<'a>(&self, root: &SessionId, members: &'a [Self]) -> Option<&'a Self> {
        let parent_id = self.parent.as_ref()?;
        (parent_id != root).then(|| members.iter().find(|m| m.session == *parent_id)).flatten()
    }
}

/// Who wrote a Board post, unifying header emblem, title, surface, and reply behavior.
enum PostAuthor<'a> {
    User,
    System,
    Lead,
    Member(&'a BoardMember),
    Unknown,
}

impl<'a> PostAuthor<'a> {
    fn resolve(post: &'a BoardPost, root: &SessionId, members: &'a [BoardMember]) -> Self {
        if post.author == "system" {
            return Self::System;
        }
        if post.author == "user" {
            return Self::User;
        }
        if post.author == root.0 {
            return Self::Lead;
        }
        match members.iter().find(|m| m.session.0 == post.author) {
            Some(member) => Self::Member(member),
            None => Self::Unknown,
        }
    }

    fn display_name(&self, post: &BoardPost) -> SharedString {
        match self {
            Self::User => tr("app.sessions_team.you"),
            Self::System => tr("app.sessions_team.host"),
            Self::Lead | Self::Unknown if !post.author_title.trim().is_empty() => {
                post.author_title.trim().to_owned().into()
            }
            Self::Member(member) if post.author_title.trim().is_empty() => member.title.clone().into(),
            Self::Member(_) => post.author_title.trim().to_owned().into(),
            Self::Lead | Self::Unknown => format!("@{}", post.author).into(),
        }
    }

    fn parent_member<'b>(&self, root: &SessionId, members: &'b [BoardMember]) -> Option<&'b BoardMember> {
        match self {
            Self::Member(member) => member.resolve_parent(root, members),
            _ => None,
        }
    }

    fn reply_target(&self, post: &BoardPost) -> Option<String> {
        match self {
            Self::User | Self::System => None,
            Self::Lead => Some("root".into()),
            Self::Member(_) | Self::Unknown => Some(post.author.clone()),
        }
    }
}

/// Shared 24×24 rounded emblem for Board post authors.
fn author_emblem(glyph: Icon, size: f32, bg: fn() -> AdaptiveColor, fg: fn() -> AdaptiveColor) -> View {
    author_emblem_of(move || glyph, size, bg, fg)
}

fn author_emblem_of(
    glyph: impl Fn() -> Icon + Copy + 'static,
    size: f32,
    bg: fn() -> AdaptiveColor,
    fg: fn() -> AdaptiveColor,
) -> View {
    view()
        .size(px(24.0))
        .rounded(crate::ui::paint::CORNER_SM)
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .bg(bg)
        .text_color(fg)
        .accessibility_elements_hidden(true)
        .child(icon_of(glyph, size))
}

/// Resolves a normalized `@mention` token relative to the post author's parent, team root, and
/// known members. Returns `(display_label, clickable_member, is_neutral_all)`.
fn resolve_mention<'a>(
    token: &str,
    author_parent: Option<&'a BoardMember>,
    root: &SessionId,
    members: &'a [BoardMember],
) -> (SharedString, Option<&'a BoardMember>, bool) {
    if token.eq_ignore_ascii_case("all") {
        return (SharedString::from("@all"), None, true);
    }
    if token.eq_ignore_ascii_case("parent") {
        if let Some(parent_member) = author_parent {
            return (SharedString::from(parent_member.short_title.clone()), Some(parent_member), false);
        }
        return (tr("app.sessions_team.lead"), None, false);
    }
    if token.eq_ignore_ascii_case("root") || token == root.0 {
        return (tr("app.sessions_team.lead"), None, false);
    }
    if let Some(member) = members.iter().find(|m| m.session.0.eq_ignore_ascii_case(token)) {
        return (SharedString::from(member.short_title.clone()), Some(member), false);
    }
    (SharedString::from(format!("@{token}")), None, false)
}

fn insert_mention_into(draft: Signal<String>, target: &str) {
    let tag = format!("@{target}");
    draft.update(|cur| {
        let already = parse_board_mentions(cur).iter().any(|m| m.eq_ignore_ascii_case(target));
        if already {
            return;
        }
        if !cur.is_empty() && !cur.ends_with(' ') && !cur.ends_with('\n') {
            cur.push(' ');
        }
        cur.push_str(&tag);
        cur.push(' ');
    });
}

/// Shared layout and reactive handles passed into individual post card builders.
#[derive(Clone, Copy)]
struct CardContext {
    root_sig: Memo<SessionId>,
    lead_icon_sig: Memo<Icon>,
    members_sig: Memo<Vec<BoardMember>>,
    handles_sig: Memo<Rc<Vec<String>>>,
    clock: Signal<f64>,
    post_refs: Stored<HashMap<u64, ElementRef>>,
    laid_out_target: Signal<u64>,
}

impl Board {
    /// Renders the team's board. Individual posts are keyed by `seq` via `each`, live timestamps
    /// tick on the host clock without rebuilding cards, jumped-to posts reveal smoothly, and
    /// scrolled content passes cleanly behind the frosted composer overlay.
    pub fn show(self, snap: impl Fn() -> TeamSnapshot + Copy + 'static) -> AnyElement {
        provide_context(self.panel.root_host.clock());
        let pane_active = PaneActive::current();
        let clock = HostClock::provided().every(BOARD_TIME_TICK, move || pane_active.is_none_or(|gate| gate.get()));
        let composer_h = signal(INITIAL_COMPOSER_CLEARANCE);
        let chip_layout = ChipSurface::provide();

        let paused = computed(move || snap().wakes_paused);
        let paused_banner = when(
            move || paused.get(),
            || {
                view()
                    .mx_3p5()
                    .mt_2()
                    .px_3p5()
                    .py_2p5()
                    .rounded(crate::ui::paint::CORNER_MD)
                    .bg(crate::ui::paint::ATTENTION_WASH)
                    .border_1()
                    .border_color(|| ink(Ink::Attention).opacity(0.35))
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(view().size(px(7.0)).rounded_full().flex_shrink_0().bg(crate::ui::paint::ATTENTION))
                    .child(
                        label(Tr("app.sessions_team.automatic_wakes_paused_at_limit_posting"), Type::Micro)
                            .flex_1()
                            .min_w(px(0.0))
                            .text_pretty()
                            .text_color(crate::ui::paint::ATTENTION_TEXT),
                    )
            },
        );

        let root_host = self.panel.root_host;
        let root_sig = computed(move || snap().root);
        let lead_icon_sig = computed(move || {
            let root = root_sig.get();
            root_host.session(&root).map_or(Icon::Agent, |s| Icon::of_agent(&s.agent))
        });
        let members_sig = computed(move || snap().members.iter().map(BoardMember::of).collect::<Vec<_>>());
        let handles_sig = computed(move || Rc::new(known_board_handles(&snap())));
        let posts_sig = computed(move || snap().posts);

        let post_refs: Stored<HashMap<u64, ElementRef>> = stored(HashMap::new());
        let feed_laid_out = signal(false);
        let laid_out_target = signal(0_u64);
        let last_revealed_nonce = stored(0_u64);
        let reading = Reading::new();
        if let Some(kb) = crate::keybindings::current_keybindings() {
            kb.set_stage_scroll_when(PaneActive::current(), move |delta: f32| reading.step(delta));
        }

        // Reveal a jumped-to post using native `ElementRef::reveal()` once the feed and target
        // card have laid out. `last_revealed_nonce` ensures each Jump request fires once while
        // repeated Jumps to the same post still re-reveal cleanly.
        effect(move || {
            let Some((seq, nonce)) = self.reveal_post.get() else { return };
            let _ = laid_out_target.get();
            if !feed_laid_out.get() {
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
            reading.reveal_target(target, ScrollAlignment::Center);
        });

        // Seed pre-layout long-post estimates for newly arriving posts without overriding heights
        // already measured on layout.
        let seeded = stored(BTreeSet::<u64>::new());
        effect(move || {
            let new_long: Vec<u64> = posts_sig.with(|posts| {
                let mut found = Vec::new();
                seeded.with(|seen| {
                    for post in posts {
                        if seen.insert(post.seq) && post.author != "system" && is_long_post(&post.body) {
                            found.push(post.seq);
                        }
                    }
                });
                found
            });
            if !new_long.is_empty() {
                self.long_posts.update(|set| {
                    for seq in new_long {
                        set.insert(seq);
                    }
                });
            }
        });

        let mounted_max_seq = untracked(|| posts_sig.with(|posts| posts.iter().map(|p| p.seq).max().unwrap_or(0)));
        let animated_seqs = stored(BTreeSet::<u64>::new());
        let visible_posts = computed(move || {
            let filter = self.filter.get();
            posts_sig.with(|posts| posts.iter().filter(|post| filter.shows(post)).cloned().collect::<Vec<_>>())
        });

        let has_any_posts = computed(move || posts_sig.with(|posts| !posts.is_empty()));
        let visible_empty = computed(move || visible_posts.with(Vec::is_empty));
        let show_toolbar = computed(move || {
            posts_sig.with(|posts| posts.len() > 1)
                || visible_posts
                    .with(|posts| self.long_posts.with(|longs| posts.iter().any(|p| longs.contains(&p.seq))))
        });

        let toolbar = when(move || show_toolbar.get(), move || self.toolbar(posts_sig, visible_posts));

        let card_ctx =
            CardContext { root_sig, lead_icon_sig, members_sig, handles_sig, clock, post_refs, laid_out_target };
        let cards = each(
            move || visible_posts.get(),
            |post: &BoardPost| post.seq,
            move |post, _| {
                let snapshot = post.get_untracked();
                let animate_enter =
                    snapshot.seq > mounted_max_seq && animated_seqs.with(|seen| seen.insert(snapshot.seq));
                self.post_card(snapshot, card_ctx, animate_enter)
            },
        );

        let to_read = computed(move || snap().newest_post > 0);
        let unread = unread_team(root_host, root_sig.get_untracked());
        let empty_board = when(
            move || !has_any_posts.get() && !root_sig.with(|root| root_host.gave_up_on_team(root)),
            move || {
                let says = move || match to_read.get() {
                    true => tr("app.sessions_team.loading_team"),
                    false => tr("app.sessions_team.team_board_is_empty_turn_reports_mention"),
                };
                view()
                    .p_6()
                    .items_center()
                    .child(label(says, Type::Meta).text_pretty().text_center().text_color(crate::ui::paint::MUTED_FG))
            },
        );

        let empty_mentions = when(
            move || has_any_posts.get() && visible_empty.get(),
            || {
                view().p_5().items_center().child(
                    label(Tr("app.sessions_team.board_no_mentions"), Type::Meta)
                        .text_pretty()
                        .text_color(crate::ui::paint::MUTED_FG),
                )
            },
        );

        let feed = view()
            .items_center()
            .on_layout(move |bounds: &Bounds<Points>| {
                chip_layout(bounds);
                if bounds.size.height.0 > 0.0 && !feed_laid_out.get_untracked() {
                    feed_laid_out.set(true);
                }
            })
            .child(
                view()
                    .w_full()
                    .max_w(px(BOARD_COLUMN))
                    .px_3p5()
                    .pt_3()
                    .pb(move || px(composer_h.get() + 12.0))
                    .gap_2p5()
                    .child(toolbar)
                    .child(empty_board)
                    .child(empty_mentions)
                    .child(view().gap_2p5().style_when(move || visible_empty.get(), |s| s.hidden()).child(cards))
                    .child(unread),
            );

        let any_working = computed(move || {
            snap().members.iter().any(|m| matches!(m.state, TeamMemberState::Starting | TeamMemberState::Working))
        });

        let (composer_overlay, input_ref, popover_open) =
            composer::board_composer(self.panel.root_host, self.draft, self.filter, composer_h, snap, move || {
                reading.to_end()
            });
        let hide_latest = move || popover_open.get();
        let pause_follow = move || {
            popover_open.get()
                || self.reveal_post.with(|req| req.is_some_and(|(_, n)| last_revealed_nonce.with(|prev| *prev != n)))
        };
        let board_scroll = reading.holds(
            scroll()
                .flex_1()
                .min_h(px(0.0))
                .test_id("team-board-scroll")
                .fading_edge_length(|| FadingEdge::both(px(12.0)))
                .on_mouse_up(move |_: &MouseEvent| input_ref.blur()),
            view().child(feed),
            pause_follow,
            || {},
        );
        let scroll_latest = scroll_to_latest_button(
            move || reading.scrolled_up() && !hide_latest(),
            move || any_working.get(),
            move || composer_h.get(),
            move || reading.to_end(),
            Some("team-board-scroll-latest"),
        );

        view()
            .flex_1()
            .min_h(px(0.0))
            .test_id("team-board")
            .child(paused_banner)
            .child(
                view()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(board_scroll)
                    .child(scroll_latest)
                    .child(composer_overlay),
            )
            .into_element()
    }

    fn toolbar(self, posts_sig: Memo<Vec<BoardPost>>, visible_posts: Memo<Vec<BoardPost>>) -> View {
        let touch = fingers();
        let tab_h = if touch { 28.0 } else { 22.0 };
        let total_count = computed(move || posts_sig.with(Vec::len));
        let mention_count = computed(move || {
            posts_sig.with(|posts| posts.iter().filter(|post| BoardFilter::Mentions.shows(post)).count())
        });
        let visible_long_seqs = computed(move || {
            self.long_posts.with(|longs| {
                visible_posts
                    .with(|posts| posts.iter().filter(|p| longs.contains(&p.seq)).map(|p| p.seq).collect::<Vec<_>>())
            })
        });

        let filter_tab =
            move |which: BoardFilter, key: &'static str, count: Memo<usize>, test_id: &'static str, idx: u16| {
                let active = move || self.filter.get() == which;
                segment_tab(active, tab_h)
                    .test_id(test_id)
                    .on_press(move || self.filter.set(which))
                    .nav_focus_scoped(NavZone::Stage, 1, idx, false, move || {
                        self.filter.set(which);
                        true
                    })
                    .child(label(Tr(key), Type::Micro).font_weight(FontWeight::MEDIUM))
                    .child(
                        label(move || SharedString::from(count.get().to_string()), Type::Micro)
                            .tabular_nums()
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
            };

        let all_open = move || {
            visible_long_seqs
                .with(|seqs| !seqs.is_empty() && self.expanded.with(|set| seqs.iter().all(|seq| set.contains(seq))))
        };
        let toggle_h = if touch { 30.0 } else { 24.0 };
        let toggle_slop = touch_hit_slop(toggle_h);
        let expand_toggle = when(
            move || visible_long_seqs.with(|seqs| !seqs.is_empty()),
            move || {
                pressable()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(toggle_h))
                    .when(!is_desktop(), |b| b.min_w(px(touch_target())).hit_slop(toggle_slop))
                    .px_2()
                    .rounded(crate::ui::paint::CORNER_SM)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .transition_colors()
                    .duration(INSTANT)
                    .ease_out()
                    .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                    .test_id("team-board-toggle-all")
                    .on_press(move || {
                        let seqs = visible_long_seqs.get_untracked();
                        let currently_all = !seqs.is_empty()
                            && self.expanded.with_untracked(|set| seqs.iter().all(|s| set.contains(s)));
                        self.expanded.update(|set| {
                            if currently_all {
                                for seq in &seqs {
                                    set.remove(seq);
                                }
                            } else {
                                for seq in &seqs {
                                    set.insert(*seq);
                                }
                            }
                        });
                    })
                    .child(icon(Icon::ArrowUpDown, 11.5))
                    .child(
                        label(
                            move || {
                                if all_open() {
                                    tr("app.sessions_team.board_collapse_long")
                                } else {
                                    tr("app.sessions_team.board_expand_all")
                                }
                            },
                            Type::Micro,
                        )
                        .font_weight(FontWeight::MEDIUM),
                    )
            },
        );

        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_0p5()
            .child(
                segment_track("app.sessions_team.board", tab_h)
                    .child(filter_tab(
                        BoardFilter::All,
                        "app.sessions_team.board_filter_all",
                        total_count,
                        "team-board-filter-all",
                        0,
                    ))
                    .child(filter_tab(
                        BoardFilter::Mentions,
                        "app.sessions_team.board_filter_mentions",
                        mention_count,
                        "team-board-filter-mentions",
                        1,
                    )),
            )
            .child(expand_toggle)
    }

    fn post_card(self, post: BoardPost, ctx: CardContext, animate_enter: bool) -> AnyElement {
        if post.author == "system" {
            return self.system_post_card(&post, ctx, animate_enter);
        }

        let seq = post.seq;
        let at_ms = post.at_ms;
        let lines = post_line_count(&post.body);
        let root = ctx.root_sig.get_untracked();
        let members = ctx.members_sig.get_untracked();
        let author = PostAuthor::resolve(&post, &root, &members);
        let is_user = matches!(author, PostAuthor::User);
        let is_lead = matches!(author, PostAuthor::Lead);
        let author_name = author.display_name(&post);
        let reply_target = author.reply_target(&post);

        let row_ref = element_ref();
        ctx.post_refs.with(|map| {
            map.insert(seq, row_ref);
        });

        let is_long = move || self.long_posts.with(|set| set.contains(&seq));
        let is_open = move || self.expanded.with(|set| set.contains(&seq));
        let folded = move || is_long() && !is_open();

        let card_bg = move || if is_user { ink(Ink::Message) } else { theme().card };

        let mark = match author {
            PostAuthor::User => {
                author_emblem(Icon::People, 12.0, crate::ui::paint::PRIMARY, crate::ui::paint::PRIMARY_FG)
            }
            PostAuthor::Lead => {
                let lead_icon = ctx.lead_icon_sig;
                author_emblem_of(move || lead_icon.get(), 12.5, crate::ui::paint::MUTED, crate::ui::paint::FOREGROUND)
            }
            PostAuthor::Member(member) => author_emblem(
                Icon::of_agent(&member.agent_name),
                12.5,
                crate::ui::paint::MUTED,
                crate::ui::paint::FOREGROUND,
            ),
            PostAuthor::System | PostAuthor::Unknown => {
                author_emblem(Icon::Agent, 12.5, crate::ui::paint::MUTED, crate::ui::paint::FOREGROUND)
            }
        };

        let link_slop = touch_hit_slop(20.0);
        let author_el: AnyElement = match author {
            PostAuthor::Member(member) => {
                let target = member.focused();
                let spoken = tr_args_string(
                    "app.sessions_team.m_title_state_inspect_session",
                    &[("m_title", &author_name), ("state", &tr("app.sessions_team.inspect"))],
                );
                pressable()
                    .min_w(px(0.0))
                    .flex_shrink(1.0)
                    .rounded(px(4.0))
                    .when(!is_desktop(), |b| b.hit_slop(link_slop))
                    .transition_colors()
                    .duration(INSTANT)
                    .ease_out()
                    .hover(|s| s.text_color(crate::ui::paint::LIVE))
                    .text_color(crate::ui::paint::FOREGROUND)
                    .accessibility_label(move || Some(SharedString::from(spoken.clone())))
                    .on_press(move || self.panel.open(target.clone()))
                    .child(label(author_name.clone(), Type::Step).font_weight(STRONG).number_of_lines(1))
                    .into_element()
            }
            _ => label(author_name, Type::Step)
                .font_weight(STRONG)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(crate::ui::paint::FOREGROUND)
                .into_element(),
        };

        let lead_tag = is_lead.then(|| pill_chip(tr("app.sessions_team.lead"), PillTone::Live));

        let handle_tag = (!is_user).then(|| {
            mono(format!("@{}", post.author), Type::Micro)
                .number_of_lines(1)
                .flex_shrink_0()
                .text_color(crate::ui::paint::MUTED_FG)
                .opacity(0.84)
        });

        let author_parent = author.parent_member(&root, &members);
        let mention_pills: Vec<AnyElement> = post
            .mentions
            .iter()
            .map(|m| {
                let (resolved, member_target, is_neutral) = resolve_mention(m, author_parent, &root, &members);
                let pill = pill_chip(resolved.clone(), if is_neutral { PillTone::Neutral } else { PillTone::Live });
                if let Some(member) = member_target {
                    let target = member.focused();
                    pressable()
                        .rounded(px(5.0))
                        .when(!is_desktop(), |b| b.hit_slop(link_slop))
                        .accessibility_label(move || Some(resolved.clone()))
                        .on_press(move || self.panel.open(target.clone()))
                        .child(pill)
                        .into_element()
                } else {
                    pill.into_element()
                }
            })
            .collect();
        let has_mentions = !mention_pills.is_empty();
        let show_meta_subline = is_lead || !is_user || has_mentions;
        let meta_subline = show_meta_subline.then(|| {
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(lead_tag)
                .child(handle_tag)
                .child(has_mentions.then(|| {
                    view()
                        .text_color(crate::ui::paint::MUTED_FG)
                        .opacity(0.6)
                        .accessibility_elements_hidden(true)
                        .child(icon(Icon::ArrowRight, 11.0))
                }))
                .children(mention_pills)
        });

        let clock = ctx.clock;
        let time_el = (at_ms > 0).then(|| {
            label(move || SharedString::from(ago(clock.get(), at_ms)), Type::Micro)
                .tabular_nums()
                .flex_shrink_0()
                .text_color(crate::ui::paint::MUTED_FG)
        });

        let header = view()
            .flex_row()
            .items_start()
            .gap_2p5()
            .px_3p5()
            .pt_3()
            .style_with(move |s| {
                if is_long() {
                    s.pb_2p5().border_b(px(0.5)).border_color(|| theme().border.opacity(0.65))
                } else {
                    s.pb_1p5()
                }
            })
            .child(mark)
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_1()
                    .child(
                        view().flex_row().items_center().justify_between().gap_2().child(author_el).child(
                            view().flex_row().items_center().gap_1p5().flex_shrink_0().child(time_el).child(
                                mono(format!("#{seq}"), Type::Micro)
                                    .tabular_nums()
                                    .text_color(crate::ui::paint::MUTED_FG)
                                    .opacity(0.65),
                            ),
                        ),
                    )
                    .child(meta_subline),
            );

        let body_text = SharedString::from(post.body);
        let handles = ctx.handles_sig;
        let prose = brief_text_with_mentions(
            move || body_text.clone(),
            move || handles.with(|list| (**list).clone()),
            Type::Step,
        );
        let measured = view().flex_shrink_0().child(prose).on_layout(move |bounds: &Bounds<Points>| {
            if bounds.size.height.0 <= 0.0 {
                return;
            }
            let measured_long = bounds.size.height.0 > BOARD_FOLDED + BOARD_FOLD_SPARES;
            let was_long = self.long_posts.with_untracked(|set| set.contains(&seq));
            if measured_long != was_long {
                self.long_posts.update(|set| {
                    if measured_long {
                        set.insert(seq);
                    } else {
                        set.remove(&seq);
                    }
                });
            }
        });

        let bottom_fade = when(folded, move || {
            view()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(56.0))
                .pointer_events(PointerEvents::None)
                .bg_linear_to_b()
                .gradient_from(move || card_bg().opacity(0.0))
                .gradient_to(card_bg)
        });

        let body_wrap =
            view().px_3p5().style_with(move |s| if is_long() { s.py_2p5() } else { s.pt_1().pb_2p5() }).child(
                view()
                    .relative()
                    .overflow_hidden()
                    .style_when(folded, |s| s.max_h(px(BOARD_FOLDED)))
                    .child(measured)
                    .child(bottom_fade),
            );

        let has_reply = reply_target.is_some();
        let show_footer = move || is_long() || has_reply;
        let touch = fingers();
        let foot_btn_h = if touch { 30.0 } else { 22.0 };
        let foot_slop = touch_hit_slop(foot_btn_h);

        let footer = when(show_footer, move || {
            let reply_for_btn = reply_target.clone();
            let toggle_btn = when(is_long, move || {
                let toggle_id = format!("team-board-toggle-{seq}");
                pressable()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(foot_btn_h))
                    .when(!is_desktop(), |b| b.min_w(px(touch_target())).hit_slop(foot_slop))
                    .px_1p5()
                    .rounded(px(5.0))
                    .text_color(crate::ui::paint::LIVE)
                    .transition_colors()
                    .duration(INSTANT)
                    .ease_out()
                    .hover(|s| s.bg(crate::ui::paint::LIVE_WASH))
                    .expanded(move || Some(is_open()))
                    .test_id(&toggle_id)
                    .on_press(move || {
                        self.expanded.update(|set| {
                            if !set.remove(&seq) {
                                set.insert(seq);
                            }
                        });
                    })
                    .child(icon_of(move || if is_open() { Icon::ChevronUp } else { Icon::ChevronDown }, 12.0))
                    .child(
                        label(
                            move || {
                                if is_open() {
                                    tr("app.sessions_team.board_collapse_post")
                                } else {
                                    tr_args("app.sessions_team.board_show_full_post", &[("lines", &lines)])
                                }
                            },
                            Type::Micro,
                        )
                        .font_weight(FontWeight::MEDIUM),
                    )
            });

            let reply_btn = reply_for_btn.map(|handle| {
                let reply_id = format!("team-board-reply-{seq}");
                pressable()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(foot_btn_h))
                    .when(!is_desktop(), |b| b.min_w(px(touch_target())).hit_slop(foot_slop))
                    .px_1p5()
                    .rounded(px(5.0))
                    .text_color(crate::ui::paint::MUTED_FG)
                    .transition_colors()
                    .duration(INSTANT)
                    .ease_out()
                    .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                    .test_id(&reply_id)
                    .on_press(move || insert_mention_into(self.draft, &handle))
                    .child(icon(Icon::MessageForward, 11.5))
                    .child(label(Tr("app.sessions_team.board_reply"), Type::Micro).font_weight(FontWeight::MEDIUM))
            });

            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .style_with(move |s| {
                    if is_long() {
                        s.py_1p5()
                            .border_t(px(0.5))
                            .border_color(|| theme().border.opacity(0.65))
                            .bg(|| theme().muted.opacity(0.28))
                    } else {
                        s.pb_2()
                    }
                })
                .child(view().flex_row().items_center().child(toggle_btn))
                .child(reply_btn)
        });

        let stage = self.stage;
        let root_for_border = root.clone();
        let root_for_enter = root.clone();
        let root_for_leave = root;
        let laid_out_target = ctx.laid_out_target;

        let card = view()
            .element_ref(&row_ref)
            .rounded(crate::ui::paint::CORNER_LG)
            .bg(card_bg)
            .border_1()
            .border_color(move || {
                if stage.flashed_team_post(&root_for_border) == Some(seq) {
                    ink(Ink::Live)
                } else if stage.hovered_team_post(&root_for_border) == Some(seq) {
                    ink(Ink::Live).opacity(0.6)
                } else {
                    theme().border.opacity(0.85)
                }
            })
            .transition_colors()
            .duration(INSTANT)
            .ease_out()
            .overflow_hidden()
            .test_id(&format!("team-board-post-{seq}"))
            .on_layout(move |bounds: &Bounds<Points>| {
                if bounds.size.height.0 > 0.0
                    && self.reveal_post.with_untracked(|req| req.is_some_and(|(target, _)| target == seq))
                    && laid_out_target.get_untracked() != seq
                {
                    laid_out_target.set(seq);
                }
            })
            .on_mouse_enter(move |_: &MouseEvent| {
                stage.set_hovered_team_post(Some((root_for_enter.clone(), seq)));
            })
            .on_mouse_leave(move |_: &MouseEvent| {
                if stage.hovered_team_post(&root_for_leave) == Some(seq) {
                    stage.set_hovered_team_post(None);
                }
            })
            .child(header)
            .child(body_wrap)
            .child(footer);
        if animate_enter {
            let arrives = motion().entering(line_arrives());
            card.bind_motion(&arrives).into_element()
        } else {
            card.into_element()
        }
    }

    fn system_post_card(self, post: &BoardPost, ctx: CardContext, animate_enter: bool) -> AnyElement {
        let seq = post.seq;
        let at_ms = post.at_ms;
        let root = ctx.root_sig.get_untracked();
        let row_ref = element_ref();
        ctx.post_refs.with(|map| {
            map.insert(seq, row_ref);
        });

        let clock = ctx.clock;
        let time_el = (at_ms > 0).then(|| {
            label(move || SharedString::from(ago(clock.get(), at_ms)), Type::Micro)
                .tabular_nums()
                .text_color(crate::ui::paint::ATTENTION_TEXT)
                .opacity(0.8)
        });
        let body_text = SharedString::from(post.body.clone());
        let stage = self.stage;
        let root_for_border = root.clone();
        let root_for_enter = root.clone();
        let root_for_leave = root;
        let laid_out_target = ctx.laid_out_target;

        let card = view()
            .element_ref(&row_ref)
            .px_3p5()
            .py_2p5()
            .rounded(crate::ui::paint::CORNER_LG)
            .bg(crate::ui::paint::ATTENTION_WASH)
            .border_1()
            .border_color(move || {
                if stage.flashed_team_post(&root_for_border) == Some(seq) {
                    ink(Ink::Live)
                } else if stage.hovered_team_post(&root_for_border) == Some(seq) {
                    ink(Ink::Live).opacity(0.6)
                } else {
                    ink(Ink::Attention).opacity(0.38)
                }
            })
            .transition_colors()
            .duration(INSTANT)
            .ease_out()
            .flex_row()
            .items_start()
            .gap_2p5()
            .test_id(&format!("team-board-post-{seq}"))
            .on_layout(move |bounds: &Bounds<Points>| {
                if bounds.size.height.0 > 0.0
                    && self.reveal_post.with_untracked(|req| req.is_some_and(|(target, _)| target == seq))
                    && laid_out_target.get_untracked() != seq
                {
                    laid_out_target.set(seq);
                }
            })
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
                    .size(px(14.0))
                    .mt(px(2.0))
                    .rounded_full()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .bg(|| ink(Ink::Attention).opacity(0.25))
                    .accessibility_elements_hidden(true)
                    .child(view().size(px(6.5)).rounded_full().bg(crate::ui::paint::ATTENTION)),
            )
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_0p5()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                label(Tr("app.sessions_team.host"), Type::Micro)
                                    .font_weight(STRONG)
                                    .text_color(crate::ui::paint::ATTENTION_TEXT),
                            )
                            .child(
                                view().flex_row().items_center().gap_1p5().child(time_el).child(
                                    mono(format!("#{seq}"), Type::Micro)
                                        .tabular_nums()
                                        .text_color(crate::ui::paint::ATTENTION_TEXT)
                                        .opacity(0.7),
                                ),
                            ),
                    )
                    .child(label(body_text, Type::Meta).text_pretty().text_color(crate::ui::paint::ATTENTION_TEXT)),
            );
        if animate_enter {
            let arrives = motion().entering(line_arrives());
            card.bind_motion(&arrives).into_element()
        } else {
            card.into_element()
        }
    }
}
