//! Session Changes / Diff view: cumulative ("All turns") or single-turn diffing, desktop file
//! sidebar with path filter and viewed tracking, mobile one-thumb file stepper, on-demand per-file
//! loading (avoiding whole-patch truncation), and inline line-range commenting into session replies.

use std::collections::HashSet;

use icebow_proto::{FileChangeKind, PatchedFile, PatchedProject, PatchedTurn};
use nsh_base::{DiffAnnotation, DiffLayout, DiffLineRange, DiffView, DiffViewApi, diff_view, input, theme};
use nsh_core::prelude::*;

use super::super::tray;
use super::diff_comment;
use crate::{
    desk::Desk,
    host::Host,
    keybindings::NavZone,
    stage::{Presentation, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{
        Corner, Icon, Ink, NavFocusable, Pick, PickStyle, STRONG, SegmentedStyle, Size, SwipeRule, Type, Variant,
        button, corner, icon, icon_of, ink, label, note, open_in, panes, pick, segmented, small_icon_button,
        swipe_committed, waiting,
    },
};

const BESIDE: &str = "beside";
const INLINE: &str = "inline";
const ALL_TURNS: &str = "all";
const ONE_TURN: &str = "turn";
const ALL_FILES_KEY: &str = "__all__";
const SIDEBAR_W: f32 = 244.0;

#[derive(Clone, Copy)]
struct ChangesState {
    at: Signal<usize>,
    selected_file: Signal<Option<String>>,
    filter_text: Signal<String>,
    viewed: Signal<HashSet<String>>,
    sidebar_open: Signal<bool>,
    commenting: Signal<Option<DiffLineRange>>,
    comment_text: Signal<String>,
}

impl ChangesState {
    fn new() -> Self {
        Self {
            at: signal(0_usize),
            selected_file: signal(None),
            filter_text: signal(String::new()),
            viewed: signal(HashSet::new()),
            sidebar_open: signal(true),
            commenting: signal(None),
            comment_text: signal(String::new()),
        }
    }
}

/// Session Changes / Diff viewer registered as a built-in [`Surface`] inside the Right Stage.
pub(in crate::screens) struct ChangesSurface {
    desk: Desk,
}

impl ChangesSurface {
    pub(in crate::screens) fn new(desk: Desk) -> Self {
        Self { desk }
    }
}

impl Surface for ChangesSurface {
    fn spec(&self) -> SurfaceSpec {
        let desk = self.desk;
        SurfaceSpec {
            id: SurfaceId::changes(),
            scope: SurfaceScope::Host,
            title: computed(|| SharedString::from("Changes")),
            close_label: computed(|| SharedString::from("Close changes")),
            icon: Icon::Changes,
            symbol: "arrow.left.arrow.right",
            min_width: 400.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || desk.stage().opened_changes().is_some()),
            badge: computed(move || {
                let (host, shown) = desk.stage().opened_changes()?;
                let count = host.session(&shown.session)?.changes?.files as usize;
                (count > 0).then_some(SurfaceBadge::Count(count))
            }),
        }
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let stage = self.desk.stage();
        let files = move || -> SharedString {
            let Some((host, shown)) = stage.opened_changes() else { return SharedString::default() };
            host.session(&shown.session)
                .and_then(|session| session.changes)
                .map(|changes| tray::files_in(&changes))
                .unwrap_or_default()
        };
        Some(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .pl_1p5()
                .child(
                    view()
                        .flex_shrink_0()
                        .text_color(|| theme().muted_foreground)
                        .child(icon_of(|| Icon::Changes, 13.0)),
                )
                .child(label("Changes", Type::Meta).font_weight(STRONG).flex_shrink_0())
                .child(when(
                    move || !files().is_empty(),
                    move || {
                        label(files, Type::Micro)
                            .number_of_lines(1_u32)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .tabular_nums()
                            .text_color(|| theme().muted_foreground)
                    },
                ))
                .into_element(),
        )
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let stage = self.desk.stage();
        let places = move || {
            let openers = stage.opened_changes().map(|(_, shown)| shown.openers).unwrap_or_default();
            openers.into_iter().map(|opener| (opener.id.into(), opener.name.into())).collect::<Vec<_>>()
        };
        let chosen = move || stage.opened_changes().and_then(|(_, shown)| shown.opener).map(SharedString::from);
        Some(
            when(
                move || !places().is_empty(),
                move || {
                    open_in(places, chosen, move |opener: &SharedString| {
                        if let Some((host, _)) = untracked(|| stage.opened_changes()) {
                            host.open_in(opener);
                        }
                    })
                },
            )
            .into_element(),
        )
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let stage = desk.stage();
        let current = computed(move || {
            let (host, shown) = stage.opened_changes()?;
            Some((host.place().home().clone(), shown.session, host))
        });
        let identity = computed(move || current.get().map(|(home, session, _)| (home, session)));
        dynamic(move || {
            let _ = identity.get();
            let Some((_, _, host)) = current.get_untracked() else {
                return view().into_element();
            };
            untracked(|| {
                let state = ChangesState::new();
                view()
                    .flex_1()
                    .min_h(px(0.0))
                    .relative()
                    .test_id("changes-view")
                    .child(when(move || host.patched().is_none(), || waiting("Opening\u{2026}")))
                    .child(when(move || host.patched().is_some(), move || changed(desk, host, ctx, state)))
                    .into_element()
            })
        })
        .into_element()
    }
}

fn kind_letter(kind: FileChangeKind) -> &'static str {
    match kind {
        FileChangeKind::Added => "A",
        FileChangeKind::Changed => "M",
        FileChangeKind::Removed => "D",
    }
}

fn kind_color(kind: FileChangeKind) -> AdaptiveColor {
    match kind {
        FileChangeKind::Added => ink(Ink::Success),
        FileChangeKind::Changed => ink(Ink::AttentionText),
        FileChangeKind::Removed => theme().destructive,
    }
}

fn split_path(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (name, dir),
        None => (path, ""),
    }
}

fn diffstat_text(added: Option<u32>, removed: Option<u32>) -> String {
    match (added, removed) {
        (Some(a), Some(r)) if a > 0 && r > 0 => format!("+{a} \u{2212}{r}"),
        (Some(a), Some(0)) if a > 0 => format!("+{a}"),
        (Some(0), Some(r)) if r > 0 => format!("\u{2212}{r}"),
        (Some(0), Some(0)) => "0".to_owned(),
        _ => "bin".to_owned(),
    }
}

fn totals_summary(files: &[PatchedFile]) -> String {
    let count = files.len();
    let noun = if count == 1 { "file" } else { "files" };
    let added: u32 = files.iter().filter_map(|f| f.added).sum();
    let removed: u32 = files.iter().filter_map(|f| f.removed).sum();
    if added == 0 && removed == 0 {
        format!("{count} {noun}")
    } else if removed == 0 {
        format!("{count} {noun} \u{b7} +{added}")
    } else if added == 0 {
        format!("{count} {noun} \u{b7} \u{2212}{removed}")
    } else {
        format!("{count} {noun} \u{b7} +{added} \u{2212}{removed}")
    }
}

fn filter_files(files: &[PatchedFile], query: &str) -> Vec<PatchedFile> {
    let trimmed = query.trim().to_lowercase();
    if trimmed.is_empty() {
        return files.to_vec();
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    files
        .iter()
        .filter(|file| {
            let lower = file.path.to_lowercase();
            words.iter().all(|w| lower.contains(w))
        })
        .cloned()
        .collect()
}

fn step_file(files: &[PatchedFile], current: Option<&str>, delta: isize) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let idx = current.and_then(|path| files.iter().position(|f| f.path == path));
    let next = match (idx, delta >= 0) {
        (None, true) => 0,
        (None, false) => files.len() - 1,
        (Some(i), _) => ((i as isize + delta).rem_euclid(files.len() as isize)) as usize,
    };
    files.get(next).map(|f| f.path.clone())
}

fn viewed_key(project_at: u32, path: &str) -> String {
    format!("{project_at}:{path}")
}

fn changed(desk: Desk, host: Host, ctx: SurfaceContext, state: ChangesState) -> impl IntoElement {
    let patched = computed(move || host.patched());
    let (side_pref, wrap_pref, _) = host.diff_prefs();
    let wide_view = move || panes() && ctx.presentation.get() == Presentation::Full;
    // Reset mode-local Split/Inline override when switching between Docked and Full so shrinking
    // back to Docked returns cleanly to Unified instead of squeezing a Split diff into 460px.
    let was_wide = std::cell::Cell::new(untracked(wide_view));
    effect(move || {
        let now = wide_view();
        if was_wide.replace(now) != now {
            side_pref.set(None);
        }
    });
    let beside = move || side_pref.get().unwrap_or_else(wide_view);
    let wrap = move || wrap_pref.get().unwrap_or_else(move || !wide_view());
    let all_turns = move || patched.with(|p| p.as_ref().is_some_and(|p| p.all_turns));
    let current_turn = move || patched.with(|p| p.as_ref().map(|p| p.turn));

    let ChangesState { at, selected_file, filter_text, viewed, sidebar_open, commenting, comment_text } = state;

    let projects = move || patched.with(|p| p.as_ref().map(|p| p.projects.clone()).unwrap_or_default());
    let place = move || -> Option<PatchedProject> {
        let all = projects();
        all.get(at.get()).or(all.first()).cloned()
    };

    // If a whole-project patch was truncated and we haven't picked an individual file yet,
    // automatically load the first file on demand so the user never hits a truncated diff wall.
    let auto_opened = stored(false);
    effect(move || {
        let Some(p) = place() else { return };
        if p.cut && p.file.is_none() && selected_file.get_untracked().is_none() && !p.files.is_empty() {
            if !auto_opened.replace(true) {
                let first = p.files[0].path.clone();
                selected_file.set(Some(first.clone()));
                host.show_patch(current_turn(), all_turns(), Some(p.at), Some(first));
            }
        } else if !p.cut {
            auto_opened.replace(false);
        }
    });

    let choose_file = move |path: Option<String>| {
        let project_at = place().map(|p| p.at);
        selected_file.set(path.clone());
        host.show_patch(current_turn(), all_turns(), project_at, path);
    };

    let toggle_viewed = move |project_at: u32, path: String| {
        let key = viewed_key(project_at, &path);
        viewed.update(|set| {
            if !set.remove(&key) {
                set.insert(key);
            }
        });
    };

    let turns = move || {
        let turns = patched.with(|p| p.as_ref().map(|p| p.turns.clone()).unwrap_or_default());
        let named = |(idx, turn): (usize, PatchedTurn)| {
            let said = turn.said.lines().next().unwrap_or_default().to_owned();
            let name = if idx == 0 { format!("Latest: {said}") } else { format!("Turn {}: {said}", turn.turn) };
            Pick { key: turn.turn.to_string().into(), name: name.into(), about: SharedString::default() }
        };
        turns.into_iter().enumerate().map(named).collect::<Vec<_>>()
    };

    let make_wrap_toggle =
        move || {
            small_icon_button(Icon::WrapText, move || {
                if wrap() { "Turn off line wrap".into() } else { "Wrap long lines".into() }
            })
            .style_when(wrap, |s| s.bg(|| theme().muted).text_color(|| theme().foreground))
            .selected(wrap)
            .on_press(move || wrap_pref.set(Some(!wrap())))
            .nav_focus_scoped(NavZone::Stage, 1, 500, false, move || {
                wrap_pref.set(Some(!wrap()));
                true
            })
        };

    let has_narrow_scope = move || turns().len() > 1 || projects().len() > 1;
    let controls = when(
        move || wide_view() || has_narrow_scope(),
        move || {
            let sidebar_toggle = when(
                move || wide_view() && place().is_some_and(|p| !p.files.is_empty()),
                move || {
                    small_icon_button(Icon::Sidebar, move || {
                        if sidebar_open.get() { "Hide files".into() } else { "Show files".into() }
                    })
                    .on_press(move || sidebar_open.update(|open| *open = !*open))
                    .nav_focus_scoped(NavZone::Stage, 1, 10, false, move || {
                        sidebar_open.update(|open| *open = !*open);
                        true
                    })
                },
            );
            let scope_pick = when(
                move || turns().len() > 1,
                move || {
                    segmented(
                        "Diff scope",
                        SegmentedStyle::Standard,
                        vec![(ALL_TURNS, None, "All turns"), (ONE_TURN, None, "One turn")],
                        move || if all_turns() { ALL_TURNS } else { ONE_TURN },
                        move |scope| {
                            let want_all = scope == ALL_TURNS;
                            selected_file.set(None);
                            host.show_patch(if want_all { None } else { current_turn() }, want_all, None, None);
                        },
                    )
                },
            );
            let turn_pick = when(
                move || !all_turns() && turns().len() > 1,
                move || {
                    pick(
                        PickStyle::Quiet,
                        || "Turn".into(),
                        turns,
                        move || current_turn().map(|t| t.to_string()).unwrap_or_default().into(),
                        || false,
                        move |key: &SharedString| {
                            let chosen = key.parse().ok();
                            selected_file.set(None);
                            host.show_patch(chosen, false, None, None);
                        },
                    )
                },
            );
            let named_projects = move || {
                projects()
                    .into_iter()
                    .enumerate()
                    .map(|(index, p)| Pick {
                        key: index.to_string().into(),
                        name: p.name.into(),
                        about: SharedString::default(),
                    })
                    .collect::<Vec<_>>()
            };
            let project_pick = when(
                move || projects().len() > 1,
                move || {
                    pick(
                        PickStyle::Quiet,
                        || "Project".into(),
                        named_projects,
                        move || {
                            let count = projects().len();
                            let current = if at.get() < count { at.get() } else { 0 };
                            current.to_string().into()
                        },
                        || false,
                        move |key: &SharedString| {
                            let next = key.parse().unwrap_or_default();
                            at.set(next);
                            selected_file.set(None);
                            if let Some(p) = projects().get(next)
                                && p.text.is_empty()
                            {
                                host.show_patch(current_turn(), all_turns(), Some(p.at), None);
                            }
                        },
                    )
                },
            );
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .style_when(wide_view, |s| s.px_4().pt_2p5().pb_2())
                .style_when(move || !wide_view(), |s| s.px_3().pt_2().pb_1p5())
                .border_b_1()
                .border_color(|| theme().border.opacity(0.6))
                .child(sidebar_toggle)
                .child(scope_pick)
                .child(turn_pick)
                .child(project_pick)
                .child(view().flex_1())
                .child(when(wide_view, move || {
                    let laid = segmented(
                        "How the changes are laid out",
                        SegmentedStyle::Standard,
                        vec![(BESIDE, Some(Icon::SideBySide), "Side by side"), (INLINE, Some(Icon::Stacked), "Inline")],
                        move || if beside() { BESIDE } else { INLINE },
                        move |way| side_pref.set(Some(way == BESIDE)),
                    );
                    view().flex_row().items_center().gap_2().child(make_wrap_toggle()).child(laid)
                }))
        },
    );

    // Full-mode file sidebar
    let sidebar = when(
        move || wide_view() && sidebar_open.get() && place().is_some_and(|p| !p.files.is_empty()),
        move || {
            let search = input()
                .value(move || filter_text.get())
                .on_change(move |text: &str| filter_text.set(text.to_owned()))
                .placeholder("Filter files\u{2026}")
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label("Filter changed files")
                .px_2p5()
                .py_1p5()
                .rounded(|| corner(Corner::Small))
                .bg(|| theme().muted.opacity(0.55))
                .text_size(px(12.5));

            let stats_line = move || -> SharedString {
                let Some(p) = place() else { return SharedString::default() };
                let total = p.files.len();
                let done =
                    viewed.with(|set| p.files.iter().filter(|f| set.contains(&viewed_key(p.at, &f.path))).count());
                if done > 0 {
                    format!("{} \u{b7} {done}/{total} viewed", totals_summary(&p.files)).into()
                } else {
                    totals_summary(&p.files).into()
                }
            };

            let all_row = {
                let is_all = move || selected_file.get().is_none();
                crate::ui::pressable()
                    .on_press(move || choose_file(None))
                    .nav_focus_scoped(NavZone::Stage, 2, 0, false, move || {
                        choose_file(None);
                        true
                    })
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_2p5()
                    .py_1p5()
                    .rounded(|| corner(Corner::Small))
                    .style_when(is_all, |s| s.bg(|| theme().muted))
                    .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
                    .accessibility_label("All changed files")
                    .child(label("All files", Type::Step).font_weight(FontWeight::MEDIUM))
            };

            let list = dynamic(move || {
                let Some(p) = place() else { return view().into_element() };
                let project_at = p.at;
                let filtered = filter_files(&p.files, &filter_text.get());
                let current = selected_file.get();
                let viewed_set = viewed.get();
                if filtered.is_empty() {
                    return view().px_2p5().py_4().child(note("No files match that filter.")).into_element();
                }
                let rows: Vec<AnyElement> = filtered
                    .into_iter()
                    .enumerate()
                    .map(|(idx, file)| {
                        let path = file.path.clone();
                        let path_click = path.clone();
                        let path_remote = path.clone();
                        let row_num = (3 + idx).min(u8::MAX as usize) as u8;
                        let is_selected = current.as_deref() == Some(path.as_str());
                        let is_viewed = viewed_set.contains(&viewed_key(project_at, &path));
                        let (name, dir) = split_path(&file.path);
                        let name_str = name.to_owned();
                        let dir_label = (!dir.is_empty()).then(|| {
                            label(dir.to_owned(), Type::Meta).number_of_lines(1).text_color(|| theme().muted_foreground)
                        });
                        let stats = diffstat_text(file.added, file.removed);
                        let kind = file.kind;
                        let file_icon = Icon::of_file(&path);
                        crate::ui::pressable()
                            .on_press(move || choose_file(Some(path_click.clone())))
                            .nav_focus_scoped(NavZone::Stage, row_num, 0, is_selected, move || {
                                choose_file(Some(path_remote.clone()));
                                true
                            })
                            .flex_row()
                            .items_start()
                            .gap_1p5()
                            .px_2p5()
                            .py_1p5()
                            .rounded(|| corner(Corner::Small))
                            .selected(move || is_selected)
                            .style_when(move || is_selected, |s| s.bg(|| ink(Ink::Selection)))
                            .active(|s| s.bg(|| theme().border))
                            .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
                            .accessibility_label(path)
                            .child(
                                view()
                                    .flex_shrink_0()
                                    .pt(px(2.0))
                                    .text_color(|| theme().muted_foreground)
                                    .child(icon(file_icon, 14.0)),
                            )
                            .child(
                                view()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(
                                        label(name_str, Type::Step)
                                            .number_of_lines(1)
                                            .style_when(move || is_selected, |s| s.font_weight(FontWeight::SEMIBOLD))
                                            .style_when(
                                                move || is_viewed && !is_selected,
                                                |s| s.text_color(|| theme().muted_foreground),
                                            ),
                                    )
                                    .child(dir_label),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .flex_shrink_0()
                                    .pt(px(2.0))
                                    .child(label(stats, Type::Meta).text_color(|| theme().muted_foreground))
                                    .child(
                                        text(kind_letter(kind))
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(move || kind_color(kind))
                                            .w(px(12.0)),
                                    )
                                    .child(when(
                                        move || is_viewed,
                                        || text("\u{2713}").text_size(px(11.0)).text_color(|| ink(Ink::Live)),
                                    )),
                            )
                            .into_element()
                    })
                    .collect();
                view().gap_0p5().children(rows).into_element()
            });

            view()
                .w(px(SIDEBAR_W))
                .flex_shrink_0()
                .border_r_1()
                .border_color(|| theme().border.opacity(0.6))
                .bg(|| theme().background)
                .p_2p5()
                .gap_2()
                .child(search)
                .child(label(stats_line, Type::Meta).px_1().text_color(|| theme().muted_foreground))
                .child(all_row)
                .child(scroll().flex_1().min_h(px(0.0)).child(list))
        },
    );

    // Docked / narrow / mobile unified sub-toolbar (file stepper + wrap + compact layout toggle)
    let mobile_stepper = when(
        move || !wide_view() && place().is_some_and(|p| !p.files.is_empty()),
        move || {
            let file_picks = move || {
                let Some(p) = place() else { return Vec::new() };
                let mut items = vec![Pick {
                    key: ALL_FILES_KEY.into(),
                    name: format!("All files ({})", p.files.len()).into(),
                    about: totals_summary(&p.files).into(),
                }];
                let viewed_set = viewed.get();
                for (idx, file) in p.files.iter().enumerate() {
                    let check = if viewed_set.contains(&viewed_key(p.at, &file.path)) { " \u{2713}" } else { "" };
                    let (name, dir) = split_path(&file.path);
                    let stats = diffstat_text(file.added, file.removed);
                    let label_name =
                        format!("{}  {name} ({}/{}){check}", kind_letter(file.kind), idx + 1, p.files.len());
                    let about = if dir.is_empty() { stats } else { format!("{dir} \u{b7} {stats}") };
                    items.push(Pick { key: file.path.clone().into(), name: label_name.into(), about: about.into() });
                }
                items
            };
            let current_key = move || {
                selected_file.get().map(SharedString::from).unwrap_or_else(|| SharedString::from(ALL_FILES_KEY))
            };
            let do_prev = move || {
                if let Some(p) = place()
                    && let Some(next) = step_file(&p.files, selected_file.get_untracked().as_deref(), -1)
                {
                    choose_file(Some(next));
                }
            };
            let prev = small_icon_button(Icon::ChevronLeft, || "Previous file".into())
                .on_press(do_prev)
                .nav_focus_scoped(NavZone::Stage, 2, 10, false, move || {
                    do_prev();
                    true
                });
            let do_next = move || {
                if let Some(p) = place()
                    && let Some(next) = step_file(&p.files, selected_file.get_untracked().as_deref(), 1)
                {
                    choose_file(Some(next));
                }
            };
            let next = small_icon_button(Icon::ChevronRight, || "Next file".into()).on_press(do_next).nav_focus_scoped(
                NavZone::Stage,
                2,
                30,
                false,
                move || {
                    do_next();
                    true
                },
            );
            let picker = pick(
                PickStyle::Quiet,
                || "File".into(),
                file_picks,
                current_key,
                || false,
                move |key: &SharedString| {
                    if key.as_ref() == ALL_FILES_KEY {
                        choose_file(None);
                    } else {
                        choose_file(Some(key.to_string()));
                    }
                },
            );
            let mark_viewed = when(
                move || selected_file.get().is_some(),
                move || {
                    let is_viewed = move || {
                        let (Some(p), Some(path)) = (place(), selected_file.get()) else { return false };
                        viewed.with(|set| set.contains(&viewed_key(p.at, &path)))
                    };
                    let words = move || -> SharedString {
                        if is_viewed() { "\u{2713} Viewed".into() } else { "Mark viewed".into() }
                    };
                    let do_toggle = move || {
                        if let (Some(p), Some(path)) = (place(), selected_file.get_untracked()) {
                            toggle_viewed(p.at, path);
                        }
                    };
                    button(Variant::Soft, Size::Xs, words).on_press(do_toggle).nav_focus_scoped(
                        NavZone::Stage,
                        2,
                        40,
                        false,
                        move || {
                            do_toggle();
                            true
                        },
                    )
                },
            );
            let compact_laid = segmented(
                "How the changes are laid out",
                SegmentedStyle::Icons,
                vec![(BESIDE, Some(Icon::SideBySide), "Side by side"), (INLINE, Some(Icon::Stacked), "Inline")],
                move || if beside() { BESIDE } else { INLINE },
                move |way| side_pref.set(Some(way == BESIDE)),
            );
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1()
                .px_2p5()
                .py_1p5()
                .bg(|| theme().muted.opacity(0.22))
                .border_b_1()
                .border_color(|| theme().border.opacity(0.6))
                .test_id("changes-file-stepper")
                .pan_activation(PanActivation::default().active_offset_x(px(14.0)).fail_offset_y(px(10.0)))
                .pan_enabled(|| !is_desktop())
                .on_pan_end(move |event: &PanEvent| {
                    let dx = event.translation.x.0;
                    let dir = if dx < 0.0
                        && swipe_committed(event.cancelled, -dx, -event.velocity_x, 320.0, SwipeRule::HORIZONTAL_TAB)
                    {
                        Some(1_isize)
                    } else if dx > 0.0
                        && swipe_committed(event.cancelled, dx, event.velocity_x, 320.0, SwipeRule::HORIZONTAL_TAB)
                    {
                        Some(-1_isize)
                    } else {
                        None
                    };
                    if let Some(step) = dir
                        && let Some(p) = place()
                        && let Some(target) = step_file(&p.files, selected_file.get_untracked().as_deref(), step)
                    {
                        choose_file(Some(target));
                    }
                })
                .child(prev)
                .child(view().flex_shrink(1.0).min_w(px(0.0)).child(picker))
                .child(next)
                .child(mark_viewed)
                .child(view().flex_1().min_w(px(4.0)))
                .child(make_wrap_toggle())
                .child(compact_laid)
        },
    );

    // Sticky single-file header bar (Full mode)
    let file_header = when(
        move || wide_view() && selected_file.get().is_some(),
        move || {
            let current = move || -> Option<(u32, PatchedFile)> {
                let p = place()?;
                let path = selected_file.get()?;
                let found = p.files.iter().find(|f| f.path == path).cloned()?;
                Some((p.at, found))
            };
            let title = move || current().map(|(_, f)| SharedString::from(f.path)).unwrap_or_default();
            let stats = move || {
                current().map(|(_, f)| SharedString::from(diffstat_text(f.added, f.removed))).unwrap_or_default()
            };
            let is_viewed = move || {
                let Some((project_at, file)) = current() else { return false };
                viewed.with(|set| set.contains(&viewed_key(project_at, &file.path)))
            };
            let viewed_label =
                move || -> SharedString { if is_viewed() { "\u{2713} Viewed".into() } else { "Mark viewed".into() } };
            let do_prev = move || {
                if let Some(p) = place()
                    && let Some(next) = step_file(&p.files, selected_file.get_untracked().as_deref(), -1)
                {
                    choose_file(Some(next));
                }
            };
            let prev = small_icon_button(Icon::ChevronLeft, || "Previous file".into())
                .on_press(do_prev)
                .nav_focus_scoped(NavZone::Stage, 2, 100, false, move || {
                    do_prev();
                    true
                });
            let do_next = move || {
                if let Some(p) = place()
                    && let Some(next) = step_file(&p.files, selected_file.get_untracked().as_deref(), 1)
                {
                    choose_file(Some(next));
                }
            };
            let next = small_icon_button(Icon::ChevronRight, || "Next file".into()).on_press(do_next).nav_focus_scoped(
                NavZone::Stage,
                2,
                110,
                false,
                move || {
                    do_next();
                    true
                },
            );
            let do_mark = move || {
                if let Some((project_at, file)) = current() {
                    toggle_viewed(project_at, file.path);
                }
            };
            let mark = button(Variant::Soft, Size::Xs, viewed_label).on_press(do_mark).nav_focus_scoped(
                NavZone::Stage,
                2,
                120,
                false,
                move || {
                    do_mark();
                    true
                },
            );
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(|| theme().border.opacity(0.6))
                .bg(|| theme().card)
                .child(
                    view()
                        .flex_shrink_0()
                        .text_color(|| theme().muted_foreground)
                        .child(icon_of(move || Icon::of_file(&title()), 14.0)),
                )
                .child(
                    label(title, Type::Step).font_weight(FontWeight::MEDIUM).flex_1().min_w(px(0.0)).number_of_lines(1),
                )
                .child(label(stats, Type::Meta).flex_shrink_0().text_color(|| theme().muted_foreground))
                .child(prev)
                .child(next)
                .child(mark)
        },
    );

    let cut = when(
        move || place().is_some_and(|p| p.cut),
        || {
            view().px_4().pt_2().child(note(
                "Only the start of this diff shows at once. Pick an individual file from the list to view it in full.",
            ))
        },
    );

    let diff_ref = component_ref::<DiffView>();
    let layout = move || if beside() { DiffLayout::Split } else { DiffLayout::Unified };
    let index = computed(move || place().map(|p| diff_comment::PatchIndex::parse(&p.text)).unwrap_or_default());
    let annotations = move || {
        commenting
            .get()
            .map(|range| {
                let mut ann = DiffAnnotation::default();
                ann.id = "diff-comment".into();
                ann.side = range.side;
                ann.line = range.end;
                vec![ann]
            })
            .unwrap_or_default()
    };
    let decorations = move || {
        let range = commenting.get();
        let api = diff_ref.api::<DiffViewApi>();
        index.with(|idx| diff_comment::comment_decorations(range, idx, api.as_deref(), ink(Ink::LiveWash)))
    };
    let add_button = move |range: &DiffLineRange| {
        let range = *range;
        view()
            .w(px(18.0))
            .h(px(18.0))
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .bg(|| theme().primary)
            .text_color(|| theme().primary_foreground)
            .on_press(move || {
                comment_text.set(String::new());
                commenting.set(Some(range));
            })
            .child(text("+").text_size(px(12.0)))
    };
    let comment_box = move |_ann: &DiffAnnotation| {
        let range = commenting.get_untracked();
        let heading = move || {
            let api = diff_ref.api::<DiffViewApi>();
            range
                .and_then(|r| index.with(|idx| idx.describe(r, api.as_deref())).map(|sel| sel.label))
                .unwrap_or_else(|| "Selected lines".to_owned())
        };
        let submit = move || {
            let Some(range) = commenting.get_untracked() else { return };
            let Some(shown) = host.shown() else { return };
            let reply = comment_text.get_untracked();
            let api = diff_ref.api::<DiffViewApi>();
            let quote = index.with(|idx| idx.quote(range, &reply, api.as_deref()));
            desk.ask_about(&host, &shown.session, quote);
            commenting.set(None);
            comment_text.set(String::new());
            host.say("Added comment to reply.");
        };
        crate::keybindings::focus_scope(
            NavZone::Stage,
            || true,
            true,
            Some(std::rc::Rc::new(move || {
                commenting.set(None);
                comment_text.set(String::new());
                true
            })),
            move || {
                let field = input()
                    .multiline(true)
                    .value(move || comment_text.get())
                    .on_change(move |text: &str| comment_text.set(text.to_owned()))
                    .placeholder("Comment on these lines")
                    .placeholder_color(|| color(theme().muted_foreground))
                    .caret_color(|| color(theme().ring))
                    .label("Comment on selected diff lines")
                    .max_h(px(120.0))
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().background)
                    .text_size(px(13.0));
                let actions = view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(button(Variant::Primary, Size::Sm, "Add to reply").on_press(submit).nav_focus_in_trap(
                        0,
                        10,
                        true,
                        move || {
                            submit();
                            true
                        },
                    ))
                    .child(
                        button(Variant::Default, Size::Sm, "Cancel")
                            .on_press(move || {
                                commenting.set(None);
                                comment_text.set(String::new());
                            })
                            .nav_focus_in_trap(0, 20, false, move || {
                                commenting.set(None);
                                comment_text.set(String::new());
                                true
                            }),
                    );
                view()
                    .mx_3()
                    .my_2()
                    .p_3()
                    .gap_2()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .child(text(heading).text_size(px(12.0)).text_color(|| theme().muted_foreground))
                    .child(field)
                    .child(actions)
            },
        )
    };

    let empty_net = when(
        move || place().is_some_and(|p| p.text.is_empty() && p.files.is_empty()),
        || view().p_5().child(note("No net changes across this range.")),
    );

    let shown_diff = diff_view()
        .component_ref(&diff_ref)
        .patch(move || place().map(|p| SharedString::from(p.text)))
        .layout(layout)
        .soft_wrap(wrap)
        .content_inset(EdgeInsets { top: px(8.0), right: px(12.0), bottom: px(16.0), left: px(12.0) })
        .select_line_on_press(true)
        .decorations(decorations)
        .annotations(annotations)
        .render_annotation(comment_box)
        .render_add_annotation(add_button)
        .flex_1()
        .min_h(px(0.0));

    let diff_pane = view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(file_header)
        .child(cut)
        .child(empty_net)
        .child(view().flex_1().min_h(px(0.0)).child(shown_diff));

    if let Some(kb) = crate::keybindings::current_keybindings() {
        kb.set_stage_scroll(move |delta: f32| {
            let dir = if delta >= 0.0 { 1 } else { -1 };
            if let Some(p) = untracked(place)
                && let Some(target) = step_file(&p.files, selected_file.get_untracked().as_deref(), dir)
            {
                choose_file(Some(target));
            }
        });
    }

    let body = view().flex_1().min_h(px(0.0)).flex_row().child(sidebar).child(diff_pane);

    view().flex_1().min_h(px(0.0)).child(controls).child(mobile_stepper).child(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, kind: FileChangeKind, added: Option<u32>, removed: Option<u32>) -> PatchedFile {
        PatchedFile { path: path.to_owned(), kind, added, removed }
    }

    #[test]
    fn split_path_and_totals_format_cleanly() {
        assert_eq!(split_path("crates/icebowd/src/sleep.rs"), ("sleep.rs", "crates/icebowd/src"));
        assert_eq!(split_path("README.md"), ("README.md", ""));
        let files = vec![
            file("a.rs", FileChangeKind::Added, Some(12), Some(0)),
            file("b.rs", FileChangeKind::Changed, Some(4), Some(3)),
        ];
        assert_eq!(totals_summary(&files), "2 files \u{b7} +16 \u{2212}3");
        assert_eq!(diffstat_text(Some(12), Some(0)), "+12");
        assert_eq!(diffstat_text(Some(0), Some(5)), "\u{2212}5");
        assert_eq!(diffstat_text(None, None), "bin");
    }

    #[test]
    fn filter_and_step_navigate_changed_files() {
        let files = vec![
            file("src/prefs.rs", FileChangeKind::Changed, Some(2), Some(1)),
            file("src/tray_icon.rs", FileChangeKind::Added, Some(100), Some(0)),
            file("crates/icebowd/src/sleep.rs", FileChangeKind::Added, Some(80), Some(0)),
        ];
        assert_eq!(filter_files(&files, "src sleep").len(), 1);
        assert_eq!(step_file(&files, None, 1).as_deref(), Some("src/prefs.rs"));
        assert_eq!(step_file(&files, Some("src/prefs.rs"), 1).as_deref(), Some("src/tray_icon.rs"));
        assert_eq!(step_file(&files, Some("src/prefs.rs"), -1).as_deref(), Some("crates/icebowd/src/sleep.rs"));
    }
}
