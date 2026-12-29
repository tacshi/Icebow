//! The team's shared message board: filterable chronological posts keyed by sequence number,
//! card-scaled Markdown, measured collapsible long briefs, live relative timestamps, author and
//! `@mention` routing (including member-specific `@parent`), and a frosted multiline composer with
//! human-readable target chips.

use std::{collections::BTreeSet, time::Duration};

use crate::{
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    keybindings::{NavZone, PaneActive},
    timeline::{HostClock, ago},
    ui::{
        INSTANT, Icon, Ink, NavFocusable, STRONG, Type, brief_text, fingers, icon, icon_of, ink, label, line_arrives,
        mono, press_scale, pressable, segment_tab, segment_track, stage_scroll, touch_hit_slop, touch_target,
    },
};
use icebow_proto::{BoardPost, HostId, SessionId, TeamMember, TeamMemberState, TeamSnapshot, parse_board_mentions};
use nsh_base::theme;
use nsh_core::{FadingEdge, prelude::*};

use super::{
    BOARD_COLUMN, Entry, FocusedMember, Panel, frosted_composer_dock, member_display_name, member_state_label,
};

const BOARD_ENTRY: Entry = Entry {
    asks: "app.sessions_team.post_to_board_session_or_all",
    spoken: "app.sessions_team.post_to_team_board",
    send: "app.sessions_team.post",
    lead_icon: None,
    send_icon: Some(Icon::Send),
    multiline: true,
    test_ids: ["team-board-input", "team-board-send"],
};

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

/// The team's shared board view and interactive composer.
#[derive(Clone, Copy)]
pub(super) struct Board {
    pub panel: Panel,
    pub draft: Signal<String>,
    pub filter: Signal<BoardFilter>,
    pub expanded: Signal<BTreeSet<u64>>,
    pub long_posts: Signal<BTreeSet<u64>>,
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

/// Shared 22×22 rounded emblem for Board post authors.
fn author_emblem(glyph: Icon, size: f32, bg: fn() -> AdaptiveColor, fg: fn() -> AdaptiveColor) -> View {
    view()
        .size(px(22.0))
        .rounded(px(6.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .bg(bg)
        .text_color(fg)
        .accessibility_elements_hidden(true)
        .child(icon(glyph, size))
}

/// Short single-line title for a member chip in the composer mention bar and routing pills.
fn short_member_label(member: &TeamMember) -> String {
    const MAX_CHARS: usize = 22;
    let title = member_display_name(member);
    let mut chars = title.chars();
    let head: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() { format!("{}\u{2026}", head.trim_end()) } else { head }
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

#[derive(Clone, PartialEq, Eq)]
struct MentionChipTarget {
    id: String,
    name: SharedString,
    sub: Option<SharedString>,
    state: Option<TeamMemberState>,
}

impl Board {
    /// Renders the team's board. Individual posts are keyed by `seq` via `each`, live timestamps
    /// tick on the host clock without rebuilding cards, and scrolled content passes cleanly behind
    /// the frosted composer overlay.
    pub fn show(self, snap: impl Fn() -> TeamSnapshot + Copy + 'static) -> AnyElement {
        let touch = fingers();
        provide_context(self.panel.root_host.clock());
        let pane_active = PaneActive::current();
        let clock = HostClock::provided().every(BOARD_TIME_TICK, move || pane_active.is_none_or(|gate| gate.get()));
        let composer_h = signal(INITIAL_COMPOSER_CLEARANCE);

        let paused = computed(move || snap().wakes_paused);
        let paused_banner = when(
            move || paused.get(),
            || {
                view()
                    .mx_3p5()
                    .mt_2()
                    .px_3()
                    .py_2()
                    .rounded(crate::ui::paint::CORNER_SM)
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

        let root_sig = computed(move || snap().root);
        let members_sig = computed(move || snap().members.iter().map(BoardMember::of).collect::<Vec<_>>());
        let posts_sig = computed(move || snap().posts);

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
            posts_sig.with(|posts| {
                posts
                    .iter()
                    .filter(|p| match filter {
                        BoardFilter::All => true,
                        BoardFilter::Mentions => !p.mentions.is_empty(),
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
        });

        let has_any_posts = computed(move || posts_sig.with(|posts| !posts.is_empty()));
        let visible_empty = computed(move || visible_posts.with(Vec::is_empty));
        let show_toolbar = computed(move || {
            posts_sig.with(|posts| posts.len() > 1)
                || visible_posts
                    .with(|posts| self.long_posts.with(|longs| posts.iter().any(|p| longs.contains(&p.seq))))
        });

        let toolbar = when(move || show_toolbar.get(), move || self.toolbar(posts_sig, visible_posts));

        let cards = each(
            move || visible_posts.get(),
            |post: &BoardPost| post.seq,
            move |post, _| {
                let snapshot = post.get_untracked();
                let animate_enter =
                    snapshot.seq > mounted_max_seq && animated_seqs.with(|seen| seen.insert(snapshot.seq));
                self.post_card(snapshot, root_sig, members_sig, clock, animate_enter)
            },
        );

        let empty_board = when(
            move || !has_any_posts.get(),
            || {
                view().p_6().items_center().child(
                    label(Tr("app.sessions_team.team_board_is_empty_turn_reports_mention"), Type::Meta)
                        .text_pretty()
                        .text_center()
                        .text_color(crate::ui::paint::MUTED_FG),
                )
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

        let feed = view().items_center().child(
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
                .child(view().gap_2p5().style_when(move || visible_empty.get(), |s| s.hidden()).child(cards)),
        );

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
            let active = |state| !matches!(state, TeamMemberState::Stopped | TeamMemberState::Failed);
            for member in team.members.into_iter().filter(|m| active(m.state)) {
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

        let drafted_mentions = computed(move || parse_board_mentions(&self.draft.get()));
        let chip_h = if touch { 30.0 } else { 23.0 };
        let chip_slop = touch_hit_slop(chip_h);

        let quick_mentions = each(
            move || mention_targets.get(),
            |target: &MentionChipTarget| target.id.clone(),
            move |target, _| {
                let id = target.with_untracked(|t| t.id.clone());
                let insert_id = id.clone();
                let picked_memo =
                    computed(move || drafted_mentions.with(|list| list.iter().any(|m| m.eq_ignore_ascii_case(&id))));
                let picked = move || picked_memo.get();
                let scale = press_scale(false);
                let has_dot = target.with_untracked(|t| t.state.is_some());
                let dot = has_dot.then(|| {
                    let color = move || match target.with(|t| t.state) {
                        Some(TeamMemberState::Starting | TeamMemberState::Working) => ink(Ink::Live),
                        Some(TeamMemberState::NeedsYou) => ink(Ink::Attention),
                        _ => theme().muted_foreground.opacity(0.45),
                    };
                    view().size(px(5.5)).rounded_full().flex_shrink_0().accessibility_elements_hidden(true).bg(color)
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
                    .on_press(move || insert_mention_into(self.draft, &insert_id))
                    .child(dot)
                    .child(label(name, Type::Micro).font_weight(FontWeight::MEDIUM).number_of_lines(1))
                    .child(sub)
            },
        );

        let send_post = move || {
            let body = self.draft.get_untracked().trim().to_owned();
            if body.is_empty() {
                return;
            }
            if !untracked(|| self.panel.root_host.connected()) {
                self.panel.root_host.say(tr_string("i18n_fixes.offline_keep_draft"));
                return;
            }
            // If the Mentions filter is active and the new post has no mentions, reveal All so
            // the user's own post doesn't seem to disappear right after posting.
            if self.filter.get_untracked() == BoardFilter::Mentions && parse_board_mentions(&body).is_empty() {
                self.filter.set(BoardFilter::All);
            }
            self.draft.set(String::new());
            self.panel.root_host.board_post(&untracked(snap).root, body);
        };

        let composer = frosted_composer_dock(
            view()
                .gap_1p5()
                .child(view().flex_row().flex_wrap().items_center().gap_1().child(quick_mentions))
                .child(BOARD_ENTRY.field(self.draft, send_post)),
        )
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .on_layout(move |bounds: &Bounds<Points>| {
            let h = bounds.size.height.0;
            if h > 0.0 && (composer_h.get_untracked() - h).abs() > 0.5 {
                composer_h.set(h);
            }
        });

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
                    .child(stage_scroll().fading_edge_length(|| FadingEdge::both(px(12.0))).child(feed))
                    .child(composer),
            )
            .into_element()
    }

    fn toolbar(self, posts_sig: Memo<Vec<BoardPost>>, visible_posts: Memo<Vec<BoardPost>>) -> View {
        let touch = fingers();
        let tab_h = if touch { 28.0 } else { 22.0 };
        let total_count = computed(move || posts_sig.with(Vec::len));
        let mention_count =
            computed(move || posts_sig.with(|posts| posts.iter().filter(|p| !p.mentions.is_empty()).count()));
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
                segment_track("app.sessions_team.board")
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

    fn post_card(
        self,
        post: BoardPost,
        root_sig: Memo<SessionId>,
        members_sig: Memo<Vec<BoardMember>>,
        clock: Signal<f64>,
        animate_enter: bool,
    ) -> AnyElement {
        if post.author == "system" {
            return self.system_post_card(&post, clock, animate_enter);
        }

        let seq = post.seq;
        let at_ms = post.at_ms;
        let lines = post_line_count(&post.body);
        let root = root_sig.get_untracked();
        let members = members_sig.get_untracked();
        let author = PostAuthor::resolve(&post, &root, &members);
        let is_user = matches!(author, PostAuthor::User);
        let is_lead = matches!(author, PostAuthor::Lead);
        let author_name = author.display_name(&post);
        let reply_target = author.reply_target(&post);

        let is_long = move || self.long_posts.with(|set| set.contains(&seq));
        let is_open = move || self.expanded.with(|set| set.contains(&seq));
        let folded = move || is_long() && !is_open();

        let card_bg = move || if is_user { ink(Ink::Message) } else { theme().card };

        let mark = match author {
            PostAuthor::User => {
                author_emblem(Icon::People, 12.0, crate::ui::paint::PRIMARY, crate::ui::paint::PRIMARY_FG)
            }
            PostAuthor::Lead => {
                author_emblem(Icon::Sparkles, 12.0, crate::ui::paint::LIVE_WASH, crate::ui::paint::LIVE)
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

        let lead_tag = is_lead.then(|| {
            view().flex_shrink_0().px_1p5().py(px(1.0)).rounded(px(4.0)).bg(crate::ui::paint::LIVE_WASH).child(
                label(Tr("app.sessions_team.lead"), Type::Micro).font_weight(STRONG).text_color(crate::ui::paint::LIVE),
            )
        });

        let handle_tag = (!is_user).then(|| {
            mono(format!("@{}", post.author), Type::Micro)
                .number_of_lines(1)
                .flex_shrink_0()
                .text_color(crate::ui::paint::MUTED_FG)
        });

        let author_parent = author.parent_member(&root, &members);
        let routing_row = (!post.mentions.is_empty()).then(|| {
            let pills: Vec<AnyElement> =
                post.mentions
                    .iter()
                    .map(|m| {
                        let (resolved, member_target, is_neutral) = resolve_mention(m, author_parent, &root, &members);
                        let pill = view()
                            .flex_shrink_0()
                            .px_1p5()
                            .py(px(1.0))
                            .rounded(px(5.0))
                            .bg(move || if is_neutral { theme().muted } else { ink(Ink::LiveWash) })
                            .child(label(resolved.clone(), Type::Micro).font_weight(FontWeight::MEDIUM).text_color(
                                move || if is_neutral { theme().muted_foreground } else { ink(Ink::Live) },
                            ));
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
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1()
                .pt(px(2.0))
                .child(view().text_color(crate::ui::paint::MUTED_FG).opacity(0.65).child(icon(Icon::ArrowRight, 11.0)))
                .children(pills)
        });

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
                    s.pb_1()
                }
            })
            .child(mark)
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_1p5()
                            .child(author_el)
                            .child(lead_tag)
                            .child(handle_tag),
                    )
                    .child(routing_row),
            )
            .child(
                view().flex_row().items_center().gap_1p5().flex_shrink_0().pt(px(1.0)).child(time_el).child(
                    mono(format!("#{seq}"), Type::Micro)
                        .tabular_nums()
                        .text_color(crate::ui::paint::MUTED_FG)
                        .opacity(0.65),
                ),
            );

        let body_text = SharedString::from(post.body);
        let prose = brief_text(move || body_text.clone(), Type::Step);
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

        let card = view()
            .rounded(crate::ui::paint::CORNER_MD)
            .bg(card_bg)
            .border_1()
            .border_color(|| theme().border.opacity(0.85))
            .overflow_hidden()
            .test_id(&format!("team-board-post-{seq}"))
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

    fn system_post_card(self, post: &BoardPost, clock: Signal<f64>, animate_enter: bool) -> AnyElement {
        let at_ms = post.at_ms;
        let time_el = (at_ms > 0).then(|| {
            label(move || SharedString::from(ago(clock.get(), at_ms)), Type::Micro)
                .tabular_nums()
                .text_color(crate::ui::paint::ATTENTION_TEXT)
                .opacity(0.8)
        });
        let body_text = SharedString::from(post.body.clone());
        let card = view()
            .px_3p5()
            .py_2p5()
            .rounded(crate::ui::paint::CORNER_MD)
            .bg(crate::ui::paint::ATTENTION_WASH)
            .border_1()
            .border_color(|| ink(Ink::Attention).opacity(0.38))
            .flex_row()
            .items_start()
            .gap_2p5()
            .test_id(&format!("team-board-post-{}", post.seq))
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
                                    mono(format!("#{}", post.seq), Type::Micro)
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

#[cfg(test)]
mod tests {
    use icebow_client::{Link, Update};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    use super::{super::tests::sample_snapshot, *};
    use crate::{desk::Desk, stage::Presentation};

    #[test]
    fn long_post_detection_and_line_counting_separate_briefs_from_pings() {
        let short = "@w-fe Looks good, go ahead.";
        assert!(!is_long_post(short));
        assert_eq!(post_line_count(short), 1);

        // 160 Chinese characters (~480 UTF-8 bytes) is a short paragraph, not a long brief.
        let cjk_short: String = "测试".repeat(80);
        assert!(cjk_short.len() >= 480);
        assert!(!is_long_post(&cjk_short), "char count should not treat 160 CJK chars as long");

        let long = (1..=14).map(|i| format!("- Line {i} of technical brief")).collect::<Vec<_>>().join("\n");
        assert!(is_long_post(&long));
        assert_eq!(post_line_count(&long), 14);
    }

    #[test]
    fn parent_mention_resolves_to_the_authors_actual_parent_member_or_lead() {
        let mut snap = sample_snapshot();
        // Make w-gpu a child of w-fe rather than w-root.
        snap.members[1].parent = Some(SessionId("w-fe".into()));
        let members: Vec<BoardMember> = snap.members.iter().map(BoardMember::of).collect();
        let (label_child_of_fe, target_fe, _) =
            resolve_mention("parent", members[1].resolve_parent(&snap.root, &members), &snap.root, &members);
        assert_eq!(label_child_of_fe.as_str(), "Frontend panel");
        assert_eq!(target_fe.map(|m| m.session.0.as_str()), Some("w-fe"));

        let (label_child_of_root, target_root, _) =
            resolve_mention("parent", members[0].resolve_parent(&snap.root, &members), &snap.root, &members);
        assert_eq!(label_child_of_root.as_str(), "Lead");
        assert!(target_root.is_none());
    }

    #[test]
    fn board_filters_mentions_expands_long_posts_and_inserts_reply_handles() {
        #[component]
        fn BoardHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-team-board-{}", nsh_core::time::unix_ms()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            host.hear_for_test(Update::Link(Link::Connected));
            let mut snap = sample_snapshot();
            let long_body = (1..=14)
                .map(|i| format!("- Spec item {i}: detailed architecture contract for iPhone Duo"))
                .collect::<Vec<_>>()
                .join("\n");
            snap.posts = vec![
                BoardPost {
                    seq: 1,
                    author: "w-root".into(),
                    author_title: "Ship Team & Board".into(),
                    mentions: Vec::new(),
                    body: format!("# Technical Brief\n\n{long_body}"),
                    at_ms: 1_000,
                },
                BoardPost {
                    seq: 2,
                    author: "w-fe".into(),
                    author_title: "Frontend panel".into(),
                    mentions: vec!["root".into()],
                    body: "@root Audit finished.".into(),
                    at_ms: 2_000,
                },
            ];
            let snap = signal(snap);
            let update_state = move || {
                snap.update(|team| {
                    team.members[0].state = TeamMemberState::Working;
                });
            };
            let board = Board {
                panel: Panel {
                    desk,
                    root_host: host,
                    focused: signal(None),
                    presentation: computed(|| Presentation::Docked),
                },
                draft: signal(String::new()),
                filter: signal(BoardFilter::All),
                expanded: signal(BTreeSet::new()),
                long_posts: signal(BTreeSet::new()),
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .child(nsh_base::button().test_id("update-member-state").on_press(update_state).child(text("Work")))
                    .child(board.show(move || snap.get()))
            })
        }

        let mut config = EngineConfig::new(Root::of::<BoardHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(460.0), Points(720.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:team-board-post-1").unwrap();
        app.wait_for("id:team-board-post-2").unwrap();
        app.wait_for("id:team-board-toggle-1").unwrap();
        // Quick-mention chips announce member status alongside the status dot.
        app.wait_for("label:/Frontend panel @w-fe, Needs you/").unwrap();

        // Expanding a collapsed brief flips aria-expanded and grows the post height.
        let collapsed_h = app.screen().layout("id:team-board-post-1").unwrap().unwrap().bounds.size.height.0;
        let heading_h = app.screen().layout("text:Technical Brief").unwrap().unwrap().bounds.size.height.0;
        assert!(heading_h <= 26.0, "card H1 must stay card-proportioned, got height {heading_h}");
        assert_eq!(app.screen().accessibility_state("id:team-board-toggle-1").unwrap().expanded, Some(false));
        app.press("id:team-board-toggle-1").unwrap();
        app.wait_for("text:Collapse post").unwrap();
        assert_eq!(app.screen().accessibility_state("id:team-board-toggle-1").unwrap().expanded, Some(true));
        let expanded_h = app.screen().layout("id:team-board-post-1").unwrap().unwrap().bounds.size.height.0;
        assert!(
            expanded_h > collapsed_h + 40.0,
            "expanding long post should reveal full content: collapsed={collapsed_h}, expanded={expanded_h}"
        );

        // Filtering to Mentions hides post #1 (no mentions) while keeping post #2.
        app.press("id:team-board-filter-mentions").unwrap();
        app.wait_for("id:team-board-post-2").unwrap();
        assert!(app.screen().layout("id:team-board-post-1").unwrap().is_none());

        // Posting without a mention while Mentions filter is on resets filter to All so it stays visible.
        app.type_text("id:team-board-input", "General status update").unwrap();
        app.press("id:team-board-send").unwrap();
        app.wait_for("id:team-board-post-1").unwrap();

        // Member state updates refresh mention-chip spoken status without rebuilding board cards
        // or collapsing an expanded brief.
        let mut s = sample_snapshot();
        let before_member = BoardMember::of(&s.members[0]);
        s.members[0].state = TeamMemberState::Working;
        assert_eq!(before_member, BoardMember::of(&s.members[0]));
        app.press("id:update-member-state").unwrap();
        app.wait_for("label:/Frontend panel @w-fe, Working/").unwrap();
        assert_eq!(app.screen().accessibility_state("id:team-board-toggle-1").unwrap().expanded, Some(true));

        // Pressing Reply inserts the author's @handle once without duplicating it.
        app.press("id:team-board-reply-2").unwrap();
        assert_eq!(app.screen().input_text("id:team-board-input").unwrap(), Some("@w-fe "));
        app.press("id:team-board-reply-2").unwrap();
        assert_eq!(app.screen().input_text("id:team-board-input").unwrap(), Some("@w-fe "));
    }
}
