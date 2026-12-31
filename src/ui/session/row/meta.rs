use std::{cell::Cell, rc::Rc};

use icebow_proto::SessionState;

use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    Face, FoldSummary, ID_COPIED_FOR, PluginOrigin, SessionFoldTone, SettlesWith, SidecarRowBadge, SidecarRowState,
    custom_worktree_branch, lead_line, shows_schedule_meta,
};
use crate::ui::{
    button::{focus_ring, hint_on, remote_cap},
    icons::{Icon, emblem_of, icon, icon_of},
    motion, room,
    status::{crisp_ring, session_badge_with_plugin},
    text::{STRONG, Type, label, mono},
    tokens::{self, Ink},
};

fn copy_id_button(key: &str, face: Memo<Face>, height: f32) -> impl IntoElement {
    let btn_key = stored(format!("{key}-copy-id"));
    let has_id = move || face.with(|f| !f.id.is_empty());
    when(has_id, move || {
        let copied = signal(false);
        let epoch = Rc::new(Cell::new(0u64));
        let tip = move || {
            if copied.get() { crate::i18n::tr("common.copied") } else { crate::i18n::tr("sessions.act.copy_id") }
        };
        let on_copy = move || {
            let value = untracked(move || face.with(|f| f.id.clone()));
            if value.is_empty() {
                return;
            }
            drop(set_clipboard_text(value.to_string()));
            let next = epoch.get().wrapping_add(1);
            epoch.set(next);
            copied.set(true);
            let epoch = Rc::clone(&epoch);
            drop(spawn(async move {
                timer(ID_COPIED_FOR).await;
                if epoch.get() == next {
                    let _ = copied.try_set(false);
                }
            }));
        };
        nsh_base::button()
            .size(px(height))
            .ml(px(-2.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .hit_slop(EdgeInsets::all(px(3.0)))
            .rounded(crate::ui::paint::CORNER_SM)
            .text_color(crate::ui::paint::MUTED_FG)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .opacity(0.0)
            .pointer_events(PointerEvents::None)
            .group_hover(|s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
            .hover(move |s| {
                s.bg(|| theme().foreground.opacity(0.08))
                    .text_color(move || if copied.get() { tokens::ink(Ink::Success) } else { theme().foreground })
            })
            .active(|s| s.bg(|| theme().foreground.opacity(0.14)).scale(motion::press_scale(false)))
            .style_when(
                move || copied.get(),
                |s| s.opacity(1.0).pointer_events(PointerEvents::Auto).text_color(crate::ui::paint::SUCCESS),
            )
            .focus_visible(|s| focus_ring(s).opacity(1.0).pointer_events(PointerEvents::Auto))
            .test_id(&btn_key.get())
            .accessibility_label(move || Some(tip()))
            .child(hint_on(tip, Placement::Top))
            .on_press(on_copy)
            .child(icon_of(move || if copied.get() { Icon::Check } else { Icon::Copy }, 12.0))
    })
}

/// The least a project's name gives way to: a short name whole, or the first letters of a long one.
const PROJECT_LEAST: f32 = 28.0;
/// The least a branch gives way to after its computer: its dot and glyph, and the first letters of
/// its name.
const BRANCH_LEAST: f32 = 48.0;
/// The `flex_shrink` of the session a row's own came from: it gives way once the project is at its
/// least, and before the time does. The marks between them never do.
const ORIGIN_GIVES: f32 = 30.0;

/// Names the button of a remote that settles a row, where the pointer finds its Settle button, and
/// says whether it does now.
pub(super) fn settle_hint(
    settles_with: Option<SettlesWith>,
    small: Type,
) -> (impl Fn() -> bool + Copy + 'static, impl IntoElement) {
    let button = computed(move || settles_with.as_ref().and_then(|with| with()));
    let hinted = move || button.with(Option::is_some);
    let hint = when(hinted, move || {
        view()
            .test_id("session-row-settles-with")
            .flex_row()
            .flex_grow(1.0)
            .flex_shrink_0()
            .items_center()
            .justify_end()
            .gap_1()
            .group_hover(|s| s.opacity(0.0))
            .child(remote_cap(move || button.get().unwrap_or_default()))
            .child(label(|| crate::i18n::tr("sessions.act.settle"), small).font_weight(STRONG))
    });
    (hinted, hint)
}

/// What the top line of a session may have besides the session itself.
#[derive(Default)]
pub(in crate::ui::session) struct TopLineExtras<'a> {
    pub(in crate::ui::session) hide_pin: bool,
    pub(in crate::ui::session) promoted: Option<FoldSummary>,
    pub(in crate::ui::session) copy_key: Option<&'a str>,
    pub(in crate::ui::session) settles_with: Option<SettlesWith>,
}

/// The top line of a session's row or tile: its mark, its project and id, and its trailing flags
/// and time, which a row that settles fades together for its Settle button when pointed at, and gives
/// over to the button a remote settles it with.
pub(in crate::ui::session) fn top_line(
    face: Memo<Face>,
    small: Type,
    height: f32,
    surface: impl Fn() -> AdaptiveColor + Copy + 'static,
    extras: TopLineExtras<'_>,
) -> View {
    let TopLineExtras { hide_pin, promoted, copy_key, settles_with } = extras;
    let state = move || face.with(|face| face.state);
    let settles = move || face.with(|face| face.settles);
    let folders = move || face.with(|face| face.folders.clone());
    let lead_emblem = move || {
        face.with(|face| {
            face.plugin
                .as_ref()
                .map(|p| p.emblem)
                .or_else(|| face.scheduled.then_some(crate::ui::icons::Emblem::Glyph(Icon::CalendarClock)))
        })
    };
    let glyph = session_badge_with_plugin(folders, lead_emblem, state, surface);
    let project = label(move || face.with(lead_line), small)
        .font_weight(FontWeight::MEDIUM)
        .number_of_lines(1_u32)
        .flex_shrink(room::GIVES_WAY)
        .min_w(px(PROJECT_LEAST))
        .text_color(|| theme().foreground.opacity(0.72));
    let id = mono(move || face.with(|face| face.id.clone()), Type::Micro)
        .flex_shrink_0()
        .tabular_nums()
        .number_of_lines(1_u32)
        .text_color(|| theme().muted_foreground.opacity(0.84));
    let from_id = move || face.with(|face| face.from.as_ref().map(|origin| origin.id.clone()));
    let origin = when(
        move || from_id().is_some(),
        move || {
            mono(move || format!("\u{2190} {}", from_id().unwrap_or_default()), Type::Micro)
                .flex_shrink(ORIGIN_GIVES)
                .min_w(px(0.0))
                .tabular_nums()
                .number_of_lines(1_u32)
                .text_color(|| theme().muted_foreground.opacity(0.78))
        },
    );
    let copy_btn = copy_key.map(|key| copy_id_button(key, face, height));
    let beside_mark = when(
        move || face.with(|face| face.beside),
        move || view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::SideBySide, 11.0)),
    );
    let sidecar_mark = when(
        move || face.with(|face| face.sidecar.is_some()),
        move || {
            let state = move || face.with(|f| f.sidecar.as_ref().map(|b| b.state));
            let tip = move || face.with(|f| f.sidecar.as_ref().map(SidecarRowBadge::spoken).unwrap_or_default());
            let indicator = dynamic(move || match state() {
                Some(SidecarRowState::Working) => view()
                    .size(px(10.0))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .child(crisp_ring(Ink::Live, 10.0))
                    .into_element(),
                Some(SidecarRowState::Attention) => {
                    view().size(px(5.5)).rounded_full().flex_shrink_0().bg(crate::ui::paint::ATTENTION).into_element()
                }
                Some(SidecarRowState::Unread) => {
                    view().size(px(5.5)).rounded_full().flex_shrink_0().bg(crate::ui::paint::LIVE).into_element()
                }
                None => view().hidden().into_element(),
            });
            let mut pill = view()
                .test_id("session-row-sidecar-badge")
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_0p5()
                .px_1()
                .h(px(16.0))
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(move || match state() {
                    Some(SidecarRowState::Attention) => tokens::ink(Ink::AttentionWash),
                    Some(SidecarRowState::Working | SidecarRowState::Unread) => tokens::ink(Ink::LiveWash),
                    None => theme().background.opacity(0.0),
                })
                .text_color(move || match state() {
                    Some(SidecarRowState::Attention) => tokens::ink(Ink::AttentionText),
                    Some(SidecarRowState::Working | SidecarRowState::Unread) => tokens::ink(Ink::Live),
                    None => theme().muted_foreground,
                })
                .child(indicator)
                .child(icon(Icon::SideBySide, 10.0));
            if is_desktop() {
                pill = pill.child(hint_on(tip, Placement::Top));
            }
            pill
        },
    );
    let promoted_check = promoted.clone();
    let promoted_label = promoted.clone();
    let promoted_tone = promoted;
    let time_text = move |src: &Option<FoldSummary>| -> SharedString {
        if let Some((text, _)) = src.as_ref().and_then(|f| f()) {
            return text;
        }
        face.with(|face| face.when.clone())
    };
    let time = when(
        move || !time_text(&promoted_check).is_empty(),
        move || {
            let promoted_label = promoted_label.clone();
            let promoted_tone = promoted_tone.clone();
            label(move || time_text(&promoted_label), small)
                .number_of_lines(1_u32)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .style_with(move |s| {
                    if let Some((_, tone)) = promoted_tone.as_ref().and_then(|f| f()) {
                        return match tone {
                            SessionFoldTone::Attention => {
                                s.font_weight(STRONG).text_color(crate::ui::paint::ATTENTION_TEXT)
                            }
                            SessionFoldTone::Live => s.font_weight(STRONG).text_color(crate::ui::paint::LIVE),
                            SessionFoldTone::Neutral => s.text_color(crate::ui::paint::MUTED_FG),
                        };
                    }
                    match state() {
                        SessionState::Running if face.with(|f| f.quiet) => {
                            s.font_weight(STRONG).text_color(crate::ui::paint::ATTENTION_TEXT)
                        }
                        SessionState::Running => s.font_weight(STRONG).text_color(crate::ui::paint::LIVE),
                        SessionState::Waiting => s.font_weight(STRONG).text_color(crate::ui::paint::ATTENTION_TEXT),
                        SessionState::Done | SessionState::Stopped => s.text_color(crate::ui::paint::MUTED_FG),
                    }
                })
        },
    );
    let pinned = move || !hide_pin && face.with(|face| face.pinned);
    let pinned_icon = when(pinned, || {
        view().flex_shrink_0().text_color(|| theme().muted_foreground.opacity(0.75)).child(icon(Icon::Pin, 11.0))
    });
    let muted = move || face.with(|face| face.muted);
    let muted_icon = when(muted, || {
        view().flex_shrink_0().text_color(|| theme().muted_foreground.opacity(0.75)).child(icon(Icon::BellOff, 11.0))
    });
    let (hinted, hint) = settle_hint(settles_with, small);
    let trail = view()
        .flex_row()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .justify_end()
        .gap_1p5()
        .style_with(move |s| if settles() { s.group_hover(|s| s.opacity(0.0)) } else { s })
        .style_when(hinted, |s| s.hidden())
        .child(pinned_icon)
        .child(sidecar_mark)
        .child(beside_mark)
        .child(muted_icon)
        .child(time);
    view()
        .flex_row()
        .h(px(height))
        .items_center()
        .gap(px(5.0))
        .text_color(crate::ui::paint::MUTED_FG)
        .child(view().flex_shrink_0().mr_0p5().child(glyph))
        .child(project)
        .child(id)
        .child(origin)
        .child(copy_btn)
        .child(trail)
        .child(hint)
}

/// Horizontal space (`width + trailing gap`) occupied by [`agent_stack`] on Line 3, used to anchor
/// a sibling fold button cleanly to the left of the provider icon stack without nesting buttons.
pub(super) fn agent_stack_trail_width(agents: &[SharedString]) -> f32 {
    match agent_icons(agents).len() {
        0 => 0.0,
        1 => 14.0 + 6.0,
        n => AGENT_CHIP + (n - 1) as f32 * (AGENT_CHIP + AGENT_CHIP_OVERLAP) + 6.0,
    }
}

/// At most this many distinct provider icons are stacked on a session row.
const MAX_AGENT_ICONS: usize = 3;
/// Diameter of each overlapping provider chip when a session has switched providers.
const AGENT_CHIP: f32 = 18.0;
/// Size of the glyph inside a stacked provider chip.
const AGENT_CHIP_GLYPH: f32 = 11.0;
/// Horizontal overlap between adjacent stacked provider chips.
const AGENT_CHIP_OVERLAP: f32 = -6.0;
/// Opacity of prior (inactive) provider glyphs inside a stack so the active one always wins.
const PRIOR_AGENT_OPACITY: f32 = 0.5;

/// Distinct provider icons for a session's agent history, oldest first and ending with the active
/// provider, capped at `MAX_AGENT_ICONS`.
fn agent_icons(agents: &[SharedString]) -> Vec<Icon> {
    let mut icons = Vec::new();
    for agent in agents {
        if agent.trim().is_empty() {
            continue;
        }
        let mark = Icon::of_agent(agent);
        icons.retain(|&seen| seen != mark);
        icons.push(mark);
    }
    if icons.len() > MAX_AGENT_ICONS {
        let drop_count = icons.len() - MAX_AGENT_ICONS;
        icons.drain(..drop_count);
    }
    icons
}

fn agent_stack(icons: &[Icon]) -> Option<View> {
    match icons {
        [] => None,
        [only] => Some(view().flex_shrink_0().items_center().justify_center().child(icon(*only, 14.0))),
        many => {
            let last = many.len() - 1;
            let chips = many.iter().enumerate().map(|(index, &mark)| {
                let active = index == last;
                let glyph = if active {
                    view().text_color(crate::ui::paint::FOREGROUND).child(icon(mark, AGENT_CHIP_GLYPH))
                } else {
                    view().opacity(PRIOR_AGENT_OPACITY).child(icon(mark, AGENT_CHIP_GLYPH))
                };
                let chip = view()
                    .size(px(AGENT_CHIP))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(crate::ui::paint::CARD)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .child(glyph);
                if index > 0 { chip.ml(px(AGENT_CHIP_OVERLAP)) } else { chip }
            });
            Some(view().flex_row().items_center().flex_shrink_0().children(chips))
        }
    }
}

fn spoken_agents(agents: &[SharedString]) -> Option<String> {
    let names: Vec<&str> = agents.iter().map(|agent| agent.trim()).filter(|agent| !agent.is_empty()).collect();
    match names.as_slice() {
        [] => None,
        [only] => Some((*only).to_owned()),
        [prior @ .., current] => Some(format!("{current} (earlier {})", prior.join(", "))),
    }
}

/// Lock-anchored active resource claim segment (`[Lock] screen`), optionally preceded by a muted
/// middot when another metadata item (remote computer or custom branch) sits before it.
fn claim_segment(
    holds: impl Fn() -> SharedString + Copy + 'static,
    preceded: impl Fn() -> bool + Copy + 'static,
    size: Type,
) -> impl IntoElement {
    when(
        move || !holds().is_empty(),
        move || {
            let sep = when(preceded, move || label("\u{00b7}", size).flex_shrink_0());
            let claim = view()
                .flex_row()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .items_center()
                .gap_1()
                .text_color(crate::ui::paint::ATTENTION_TEXT)
                .child(icon(Icon::Lock, 12.0).flex_shrink_0())
                .child(label(holds, size).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(0.0)));
            view().flex_row().flex_shrink(1.0).min_w(px(0.0)).items_center().gap_1p5().child(sep).child(claim)
        },
    )
}

/// Quiet plugin origin segment (`· [Emblem] Discord`) shown in the metadata line for
/// project-bound plugin sessions (where line 1 keeps the project tile and name).
fn plugin_segment(
    plugin: impl Fn() -> Option<PluginOrigin> + Copy + 'static,
    preceded: impl Fn() -> bool + Copy + 'static,
    size: Type,
) -> impl IntoElement {
    when(
        move || plugin().is_some(),
        move || {
            let sep = when(preceded, move || label("\u{00b7}", size).flex_shrink_0());
            let emblem = move || plugin().map_or(crate::ui::icons::Emblem::Glyph(Icon::Plugin), |p| p.emblem);
            let name = move || plugin().map(|p| p.name).unwrap_or_default();
            view()
                .test_id("session-row-plugin-meta")
                .flex_row()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .child(sep)
                .child(
                    view()
                        .flex_row()
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .items_center()
                        .gap_1()
                        .child(emblem_of(emblem, 13.0))
                        .child(label(name, size).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(0.0))),
                )
        },
    )
}

/// Quiet schedule origin segment (`· [CalendarClock] Scheduled`) shown in the metadata line for
/// project-scoped or plugin-owned scheduled sessions (where line 1 keeps the project or plugin).
fn schedule_segment(
    scheduled: impl Fn() -> bool + Copy + 'static,
    preceded: impl Fn() -> bool + Copy + 'static,
    size: Type,
) -> impl IntoElement {
    when(scheduled, move || {
        let sep = when(preceded, move || label("\u{00b7}", size).flex_shrink_0());
        view()
            .test_id("session-row-schedule-meta")
            .flex_row()
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .items_center()
            .gap_1p5()
            .child(sep)
            .child(
                view()
                    .flex_row()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .items_center()
                    .gap_1()
                    .child(icon(Icon::CalendarClock, 12.5).flex_shrink_0())
                    .child(
                        label(|| crate::i18n::tr("app.session_row.scheduled"), size)
                            .number_of_lines(1_u32)
                            .flex_shrink(1.0)
                            .min_w(px(0.0)),
                    ),
            )
    })
}

/// Third line for sidebar `SessionRow`: always rendered with the session's computer (muted for
/// the local machine, slightly stronger contrast for remote hosts), any plugin origin (for
/// project-bound plugin sessions), schedule origin (for project-bound or plugin-owned schedules),
/// custom worktree branch, and active resource claim on the left, and any inline team/thread
/// disclosure pill plus provider icon stack on the right.
pub(in crate::ui::session) fn row_meta(
    key: &str,
    face: Memo<Face>,
    size: Type,
    height: f32,
    fold_pill: Option<AnyElement>,
) -> View {
    let computer = move || face.with(|face| face.computer.clone());
    let remote = move || face.with(|face| face.remote);
    let moves = move || face.with(|face| face.moves_to.is_some());
    let plugin_meta = move || face.with(|face| (!face.folders.is_empty()).then(|| face.plugin.clone()).flatten());
    let schedule_meta = move || face.with(shows_schedule_meta);
    let branch = move || face.with(custom_worktree_branch);
    let holds = move || face.with(|face| face.holds.clone());
    let agents = move || face.with(|face| face.agents.clone());
    let has_computer = move || !computer().is_empty();
    let moves_to = move || face.with(|face| face.moves_to.clone().unwrap_or_default());
    let on_computer = when(has_computer, move || {
        let lead = dynamic(move || match moves() {
            true => crisp_ring(Ink::Live, 13.0).into_element(),
            false => icon(Icon::Computer, 13.0).into_element(),
        });
        view()
            .flex_row()
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .items_center()
            .gap_1p5()
            .style_with(move |s| {
                if moves() {
                    s.text_color(crate::ui::paint::LIVE)
                } else if remote() {
                    s.text_color(|| theme().foreground.opacity(0.85))
                } else {
                    s.text_color(crate::ui::paint::MUTED_FG)
                }
            })
            .child(view().flex_shrink_0().child(lead))
            .child(label(computer, size).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(0.0)))
            .child(when(moves, || icon(Icon::ArrowRight, 11.0).flex_shrink_0()))
            .child(when(moves, move || label(moves_to, size).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(0.0))))
    });
    let from_plugin = plugin_segment(plugin_meta, has_computer, size);
    let from_schedule = schedule_segment(schedule_meta, move || has_computer() || plugin_meta().is_some(), size);
    let has_before_branch = move || has_computer() || plugin_meta().is_some() || schedule_meta();
    let on_branch = when(
        move || branch().is_some(),
        move || {
            let sep = when(has_before_branch, move || label("\u{00b7}", size).flex_shrink_0());
            view()
                .flex_row()
                .flex_shrink(room::GIVES_WAY)
                .min_w(px(BRANCH_LEAST))
                .items_center()
                .gap_1()
                .child(sep)
                .child(icon(Icon::Branch, 11.0).flex_shrink_0())
                .child(
                    mono(move || branch().unwrap_or_default(), Type::Micro)
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
        },
    );
    let held = claim_segment(holds, move || has_before_branch() || branch().is_some(), size);
    let left = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .child(on_computer)
        .child(from_plugin)
        .child(from_schedule)
        .child(on_branch)
        .child(held);
    let agents_id = stored(format!("{key}-agents"));
    let marks = computed(move || agent_icons(&agents()));
    let by = dynamic(move || {
        let icons = marks.get();
        let id = agents_id.get();
        untracked(|| agent_stack(&icons).map(|stack| stack.test_id(&id)))
    });
    let right = view().flex_row().flex_shrink_0().items_center().gap_1p5().child(fold_pill).child(by);
    view()
        .mt(px(3.0))
        .h(px(height))
        .flex_row()
        .items_center()
        .gap_1p5()
        .text_color(crate::ui::paint::MUTED_FG)
        .child(left)
        .child(right)
}

/// Where a session runs: its computer, any project-bound plugin or schedule origin, custom
/// worktree branch and what it holds there, and its agent(s) at the end (used by Glance tiles).
pub(in crate::ui::session) fn place(
    computer: impl Fn() -> SharedString + Copy + 'static,
    plugin: impl Fn() -> Option<PluginOrigin> + Copy + 'static,
    scheduled: impl Fn() -> bool + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
    holds: impl Fn() -> SharedString + Copy + 'static,
    agents: impl Fn() -> Vec<SharedString> + Copy + 'static,
    size: Type,
) -> View {
    let from_plugin = plugin_segment(plugin, || true, size);
    let from_schedule = schedule_segment(scheduled, || true, size);
    let on_branch = when(
        move || branch().is_some(),
        move || {
            view()
                .flex_row()
                .flex_shrink(room::GIVES_WAY)
                .min_w(px(BRANCH_LEAST))
                .items_center()
                .gap_1()
                .child(label("\u{00b7}", size).flex_shrink_0())
                .child(icon(Icon::Branch, 11.0).flex_shrink_0())
                .child(
                    label(move || branch().unwrap_or_default(), size)
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
        },
    );
    let held = claim_segment(holds, || true, size);
    let on = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .child(icon(Icon::Computer, 14.0).flex_shrink_0())
        .child(label(computer, size).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(0.0)))
        .child(from_plugin)
        .child(from_schedule)
        .child(on_branch)
        .child(held);
    let marks = computed(move || agent_icons(&agents()));
    let by = dynamic(move || {
        let icons = marks.get();
        untracked(|| agent_stack(&icons))
    });
    let spoken = move || {
        let mut said = computer().to_string();
        if let Some(plugin) = plugin() {
            said.push_str(", ");
            said.push_str(&crate::i18n::tr_args_string("sessions.turn.said.via_plugin", &[("plugin", &plugin.name)]));
        }
        if scheduled() {
            said.push_str(", ");
            said.push_str(&crate::i18n::tr_string("app.session_row.scheduled"));
        }
        if let Some(branch) = branch() {
            said.push_str(&format!(", branch {branch}"));
        }
        if !holds().is_empty() {
            said.push_str(&format!(", holds {}", holds()));
        }
        if let Some(used) = spoken_agents(&agents()) {
            said.push_str(&format!(", {used}"));
        }
        SharedString::from(said)
    };
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .text_color(crate::ui::paint::MUTED_FG)
        .accessible(true)
        .label(spoken)
        .child(on)
        .child(by)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(all: &[&'static str]) -> Vec<SharedString> {
        all.iter().map(|&name| SharedString::from(name)).collect()
    }

    #[test]
    fn stacked_provider_icons_deduplicate_keep_active_last_and_cap_at_three() {
        assert_eq!(agent_icons(&names(&["Claude Code"])), vec![Icon::Claude]);
        assert_eq!(agent_icons(&names(&["Claude Code", "Antigravity"])), vec![Icon::Claude, Icon::Antigravity]);
        assert_eq!(
            agent_icons(&names(&["Claude Code", "Antigravity", "Claude Code"])),
            vec![Icon::Antigravity, Icon::Claude]
        );
        assert_eq!(
            agent_icons(&names(&["Custom", "Claude Code", "Codex", "Antigravity"])),
            vec![Icon::Claude, Icon::OpenAi, Icon::Antigravity]
        );
    }
}
