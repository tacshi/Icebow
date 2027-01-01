use crate::ui::room;
use std::rc::Rc;

use icebow_proto::{Mention, Quote};
use nsh_base::{text_view, text_view::MarkdownOptions, theme};
use nsh_core::{ResizeMode, element::ImageSrc, prelude::*};

use super::{
    Marks,
    plugin_card::PluginEmblems,
    prose::{QuoteRoom, Raised, numbered_code_blocks, quotable},
    words,
};
use crate::{
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    timeline::{PictureLoad, Said, SentFile, SentPicture, is_video},
    ui::{
        button::{NavFocusable, focus_ring, hint_on},
        icons::{Emblem, Icon, emblem_of, icon, icon_of},
        line::{Along, Fill, Shown, went_along},
        motion,
        session::row::PluginOrigin,
        status::muted_ring,
        text::{STRONG, Type, label, quoted, unmarked},
        tokens::{self, Ink},
    },
};

/// Structured provenance for a session's opening scheduled turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledTurnInfo {
    /// Localized schedule cadence (e.g. `"Every 3h"`, `"Daily at 08:30"`), when known.
    pub cadence: Option<SharedString>,
    /// Plugin owning the schedule, when a plugin manages it.
    pub plugin: Option<PluginOrigin>,
}

/// Timeline context supplying structured schedule provenance and an optional action that opens
/// Settings → Schedules when pressing the `Scheduled` eyebrow.
#[derive(Clone)]
pub struct ScheduledTurnContext {
    pub info: Rc<dyn Fn() -> Option<ScheduledTurnInfo>>,
    pub open_settings: Option<Rc<dyn Fn()>>,
}

pub(super) fn said(
    of: impl Fn() -> Said + Copy + 'static,
    is_opening: impl Fn() -> bool + Copy + 'static,
    animate_enter: bool,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    acts: View,
    shown: Signal<bool>,
) -> impl IntoElement {
    let raw_words = move || of().text;
    let about = move || of().about;
    let from = move || of().from;
    let schedule_ctx = use_context::<ScheduledTurnContext>();
    let schedule_info_ctx = schedule_ctx.clone();
    let scheduled_info = move || -> Option<ScheduledTurnInfo> {
        if from().is_some() || !is_opening() {
            return None;
        }
        // When the session screen provides `ScheduledTurnContext`, trust it authoritatively so
        // forks of scheduled sessions (which drop schedule provenance) do not still show a
        // `"Scheduled"` eyebrow from copied prompt text.
        if let Some(ctx) = schedule_info_ctx.as_ref() {
            return (ctx.info)();
        }
        let raw = raw_words();
        let after_plugin = icebow_proto::clean_plugin_title(&raw);
        icebow_proto::parse_scheduled_prompt(after_plugin)
            .has_scaffolding()
            .then_some(ScheduledTurnInfo { cadence: None, plugin: None })
    };
    let prev_run = move || -> Option<(Option<SharedString>, SharedString)> {
        if from().is_some() || !is_opening() {
            return None;
        }
        let raw = raw_words();
        let after_plugin = icebow_proto::clean_plugin_title(&raw);
        icebow_proto::parse_scheduled_prompt(after_plugin).previous_run.map(|prev| {
            (prev.ago.map(|ago| SharedString::from(ago.to_owned())), SharedString::from(prev.summary.to_owned()))
        })
    };
    let plugin_id = move || {
        from().is_none().then(|| {
            let raw = raw_words();
            icebow_proto::parse_plugin_message(&raw).map(|(id, _)| SharedString::from(id.to_owned()))
        })?
    };
    let words = move || {
        let raw = raw_words();
        if from().is_none() {
            if is_opening() {
                let cleaned = icebow_proto::clean_message_text(&raw);
                if cleaned.len() != raw.len() {
                    return SharedString::from(cleaned.to_owned());
                }
            } else if let Some((_, body)) = icebow_proto::parse_plugin_message(&raw) {
                return SharedString::from(body.to_owned());
            }
        }
        raw
    };
    let is_sending = move || of().sending;
    let along = move || {
        let said = of();
        said.files
            .iter()
            .enumerate()
            .map(|(idx, file)| sent_file(idx, file))
            .chain(said.mentions.iter().map(pointed_at))
            .collect::<Vec<_>>()
    };
    let about_keyed = move || about().into_iter().enumerate().collect::<Vec<_>>();
    let has_bubble = move || !words().trim().is_empty() || !about().is_empty() || prev_run().is_some();
    let raised = Raised::provide();
    let marks = Marks::current();
    let turn_width = signal(0.0_f32);
    let bubble = when(has_bubble, move || {
        let raised = Raised::provide();
        provide_context(QuoteRoom::end_aligned(turn_width, 16.0));
        view()
            .test_id("said-bubble")
            .z_index(move || raised.z_index())
            .max_w(relative(BUBBLE))
            .px_4()
            .py_3()
            .gap_2()
            .rounded(crate::ui::paint::CORNER_LG)
            .bg(|| tokens::ink(Ink::Message))
            .transition_opacity()
            .duration(if motion::is_reduced() { 0.0 } else { motion::INSTANT })
            .ease_out()
            .style_when(is_sending, |s| s.opacity(0.88))
            .child(marks.map(Marks::light))
            .child(each(
                about_keyed,
                |(idx, quote): &(usize, Quote)| (*idx, quote.words.clone()),
                move |item, _| sent_quote(item, on_ask, on_look),
            ))
            .child(previous_run_strip(prev_run))
            .child(when(move || !words().trim().is_empty(), move || in_own_words(words, on_ask)))
    });
    // Without a bubble, what was sent instead of words lights up.
    let ring = move || when(move || !has_bubble(), move || marks.map(Marks::ring)).into_element();
    let sending_status = when(is_sending, || {
        let arrives = motion().entering(motion::line_arrives());
        view()
            .test_id("said-sending")
            .bind_motion(&arrives)
            .flex_row()
            .items_center()
            .gap_1p5()
            .pr_1()
            .child(muted_ring(11.0))
            .child(label(Tr("app.host.sending"), Type::Micro).text_color(crate::ui::paint::MUTED_FG))
    });
    let emblems = use_context::<PluginEmblems>();
    let schedule_eyebrow = scheduled_eyebrow(scheduled_info.clone(), schedule_ctx.and_then(|ctx| ctx.open_settings));
    let plugin_eyebrow = when(
        move || plugin_id().is_some() && scheduled_info().is_none(),
        move || {
            let emblems_for_icon = emblems.clone();
            let emblems_for_name = emblems.clone();
            let emblem = move || {
                let id = plugin_id().unwrap_or_default();
                emblems_for_icon.as_ref().and_then(|all| all.emblem(id.as_ref())).unwrap_or(Emblem::Glyph(Icon::Plugin))
            };
            let name = move || {
                let id = plugin_id().unwrap_or_default();
                emblems_for_name
                    .as_ref()
                    .map(|all| all.name(id.as_ref()))
                    .unwrap_or_else(|| SharedString::from(icebow_proto::plugin_short_name(id.as_ref())))
            };
            let via = computed(move || tr_args("sessions.turn.said.via_plugin", &[("plugin", &name())]));
            view()
                .test_id("said-plugin-eyebrow")
                .flex_row()
                .items_center()
                .gap_1p5()
                .pr_1()
                .max_w(relative(BUBBLE))
                .accessible(true)
                .label(move || via.get())
                .child(emblem_of(emblem, 14.0))
                .child(
                    label(move || via.get(), Type::Meta).number_of_lines(1_u32).text_color(crate::ui::paint::MUTED_FG),
                )
        },
    );
    let ready_video_quote = move |key: &SharedString| -> Option<Quote> {
        of().files.iter().enumerate().find_map(|(idx, file)| match file {
            SentFile::Ready(file)
                if file.place.is_empty()
                    && is_video(&file.name)
                    && format!("sent-file {idx} {}", file.name) == key.as_str() =>
            {
                Some(Quote::picture(&file.name, &file.in_words()))
            }
            _ => None,
        })
    };
    let can_quote_along = move |key: &SharedString| ready_video_quote(key).is_some();
    let quote_along = move |key: &SharedString| {
        if let Some(quote) = untracked(|| ready_video_quote(key)) {
            on_ask(quote);
        }
    };
    let swipe_words = move || {
        let text = words();
        if !text.trim().is_empty() {
            return text;
        }
        of().files
            .iter()
            .find_map(|file| match file {
                SentFile::Ready(file) if file.place.is_empty() && is_video(&file.name) => {
                    Some(SharedString::from(Quote::picture(&file.name, &file.in_words()).words))
                }
                _ => None,
            })
            .unwrap_or_default()
    };
    let ready_acts = view().style_when(is_sending, |s| s.hidden()).child(acts);
    let should_enter = animate_enter || untracked(is_sending);
    let turn = view()
        .group()
        .items_end()
        .gap_1p5()
        .pt_1()
        .on_layout(move |bounds: &Bounds<Points>| turn_width.set(bounds.size.width.0))
        .on_long_press(move || shown.update(|shown| *shown = !*shown))
        .child(when(
            move || from().is_some(),
            move || {
                label(
                    move || tr_args("sessions.turn.said.from_agent", &[("from", &from().unwrap_or_default())]),
                    Type::Meta,
                )
                .text_pretty()
                .text_right()
                .max_w(relative(BUBBLE))
                .text_color(crate::ui::paint::MUTED_FG)
            },
        ))
        .child(schedule_eyebrow)
        .child(plugin_eyebrow)
        .child(sent_pictures(move || of().pictures, on_look, ring))
        .child(
            view()
                .max_w_full()
                .style_when(move || along().is_empty(), |s| s.hidden())
                .child(went_along(along, can_quote_along, quote_along))
                .child(ring()),
        )
        .child(bubble)
        .child(sending_status)
        .child(ready_acts);
    let turn = if should_enter {
        let arrives = motion().entering(motion::message_arrives());
        turn.bind_motion(&arrives)
    } else {
        turn
    };
    let row = swipe_to_quote(turn, swipe_words, on_ask, "swipe-quote-said").z_index(move || raised.z_index());
    match marks {
        Some(marks) => marks.place(row),
        None => row,
    }
}

/// Quiet `Scheduled` eyebrow rendered directly above a scheduled session's opening bubble,
/// mirroring the plugin `via <Plugin>` eyebrow. Clickable to open Settings → Schedules when an
/// `open_settings` callback is provided.
fn scheduled_eyebrow(
    info: impl Fn() -> Option<ScheduledTurnInfo> + Clone + 'static,
    open_settings: Option<Rc<dyn Fn()>>,
) -> impl IntoElement {
    let has_info = info.clone();
    when(
        move || has_info().is_some(),
        move || {
            let info_for_body = info.clone();
            let info_for_spoken = info.clone();
            let spoken = computed(move || {
                let mut parts = vec![tr_string("sessions.turn.said.scheduled")];
                if let Some(meta) = info_for_spoken() {
                    if let Some(plugin) = meta.plugin
                        && !plugin.name.is_empty()
                    {
                        parts.push(plugin.name.to_string());
                    }
                    if let Some(cadence) = meta.cadence
                        && !cadence.is_empty()
                    {
                        parts.push(cadence.to_string());
                    }
                }
                SharedString::from(parts.join(" \u{00b7} "))
            });
            let inner = move || {
                let info_plugin = info_for_body.clone();
                let info_plugin_show = info_for_body.clone();
                let info_cadence = info_for_body.clone();
                let info_cadence_show = info_for_body.clone();
                let plugin_part = when(
                    move || info_plugin_show().and_then(|m| m.plugin).is_some(),
                    move || {
                        let info_emblem = info_plugin.clone();
                        let info_name = info_plugin.clone();
                        let emblem = move || {
                            info_emblem().and_then(|m| m.plugin).map_or(Emblem::Glyph(Icon::Plugin), |p| p.emblem)
                        };
                        let name = move || info_name().and_then(|m| m.plugin).map(|p| p.name).unwrap_or_default();
                        view()
                            .flex_row()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .child(label("\u{00b7}", Type::Meta).flex_shrink_0())
                            .child(emblem_of(emblem, 13.0))
                            .child(label(name, Type::Meta).number_of_lines(1_u32))
                    },
                );
                let cadence_part = when(
                    move || info_cadence_show().and_then(|m| m.cadence).is_some_and(|c| !c.is_empty()),
                    move || {
                        let info_text = info_cadence.clone();
                        view()
                            .flex_row()
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .items_center()
                            .gap_1()
                            .child(label("\u{00b7}", Type::Meta).flex_shrink_0())
                            .child(
                                label(move || info_text().and_then(|m| m.cadence).unwrap_or_default(), Type::Meta)
                                    .number_of_lines(1_u32)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0)),
                            )
                    },
                );
                view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .min_w(px(0.0))
                    .child(icon(Icon::CalendarClock, 13.5).flex_shrink_0())
                    .child(label(Tr("sessions.turn.said.scheduled"), Type::Meta).number_of_lines(1_u32).flex_shrink_0())
                    .child(plugin_part)
                    .child(cadence_part)
            };
            if let Some(open) = open_settings.clone() {
                let open_press = Rc::clone(&open);
                let mut btn = nsh_base::button()
                    .test_id("said-schedule-eyebrow")
                    .flex_row()
                    .items_center()
                    .px_1p5()
                    .py_0p5()
                    .max_w(relative(BUBBLE))
                    .rounded(crate::ui::paint::CORNER_SM)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .transition_colors()
                    .duration(motion::INSTANT)
                    .ease_out()
                    .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                    .active(|s| s.bg(crate::ui::paint::BORDER))
                    .focus_visible(focus_ring)
                    .accessibility_label(move || {
                        Some(SharedString::from(format!(
                            "{}. {}",
                            spoken.get(),
                            tr_string("sessions.turn.said.scheduled_open_settings")
                        )))
                    })
                    .on_press(move || open_press())
                    .child(inner());
                if is_desktop() {
                    btn = btn.child(hint_on(Tr("sessions.turn.said.scheduled_open_settings"), Placement::Top));
                }
                btn.into_element()
            } else {
                view()
                    .test_id("said-schedule-eyebrow")
                    .flex_row()
                    .items_center()
                    .pr_1()
                    .max_w(relative(BUBBLE))
                    .text_color(crate::ui::paint::MUTED_FG)
                    .accessible(true)
                    .label(move || spoken.get())
                    .child(inner())
                    .into_element()
            }
        },
    )
}

/// Localizes the English relative age embedded in `[Previous scheduled run (11h ago): ...]`
/// using Icebow's `app.time.*` catalog so non-English locales never show raw English `11h ago`.
fn localize_previous_run_ago(raw: &str) -> SharedString {
    let trimmed = raw.trim();
    let Some(unit_part) = trimmed.strip_suffix(" ago").map(str::trim) else {
        return SharedString::from(trimmed.to_owned());
    };
    let Some((num_part, unit)) = unit_part.len().checked_sub(1).and_then(|split| {
        unit_part.is_char_boundary(split).then(|| (&unit_part[..split], unit_part.as_bytes()[split]))
    }) else {
        return SharedString::from(trimmed.to_owned());
    };
    let Ok(n) = num_part.trim().parse::<u64>() else {
        return SharedString::from(trimmed.to_owned());
    };
    let localized = match unit {
        b's' => tr_string("app.time.just_now"),
        b'm' if n == 0 => tr_string("app.time.just_now"),
        b'm' => tr_args_string("app.time.minutes_ago", &[("n", &n)]),
        b'h' => tr_args_string("app.time.hours_ago", &[("n", &n)]),
        b'd' => tr_args_string("app.time.days_ago", &[("n", &n)]),
        _ => return SharedString::from(trimmed.to_owned()),
    };
    SharedString::from(localized)
}

/// Quiet collapsible strip inside a scheduled opening bubble showing the summary carried forward
/// from the previous run (`Memory::LastSummary`). Without one nothing stands in its place, as even
/// an empty view would take the bubble's gap.
fn previous_run_strip(
    prev_run: impl Fn() -> Option<(Option<SharedString>, SharedString)> + Copy + 'static,
) -> impl IntoElement {
    let expanded = signal(false);
    when(
        move || prev_run().is_some(),
        move || {
            let heading = move || match prev_run().and_then(|(ago, _)| ago) {
                Some(ago) => {
                    let localized = localize_previous_run_ago(&ago);
                    tr_args("sessions.turn.said.previous_run_ago", &[("ago", &localized)])
                }
                None => tr("sessions.turn.said.previous_run"),
            };
            let summary = move || prev_run().map(|(_, text)| text).unwrap_or_default();
            let toggle = move || {
                motion::glides();
                expanded.update(|open| *open = !*open);
            };
            let head = view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .text_color(crate::ui::paint::MUTED_FG)
                .child(
                    view()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .gap_1p5()
                        .child(icon(Icon::History, 12.0).flex_shrink_0())
                        .child(
                            label(heading, Type::Micro)
                                .font_weight(STRONG)
                                .number_of_lines(1_u32)
                                .flex_shrink(1.0)
                                .min_w(px(0.0)),
                        ),
                )
                .child(
                    icon_of(move || if expanded.get() { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0)
                        .flex_shrink_0(),
                );
            let body = dynamic(move || {
                let text = label(summary, Type::Meta).text_color(crate::ui::paint::MUTED_FG).text_pretty();
                if expanded.get() { text.into_element() } else { text.number_of_lines(1_u32).into_element() }
            });
            nsh_base::button()
                .test_id("said-previous-run")
                .w_full()
                .items_stretch()
                .px_2p5()
                .py_1p5()
                .gap_1()
                .rounded(crate::ui::paint::CORNER_SM)
                .border_1()
                .border_color(|| theme().border.opacity(0.85))
                .border_l(px(2.5))
                .bg(|| theme().background.opacity(0.45))
                .transition_colors()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().background.opacity(0.72)))
                .active(|s| s.bg(|| theme().background.opacity(0.85)))
                .focus_visible(focus_ring)
                .accessibility_label(move || {
                    let action = if expanded.get() {
                        tr_string("sessions.turn.said.hide_previous_run")
                    } else {
                        tr_string("sessions.turn.said.show_previous_run")
                    };
                    Some(SharedString::from(format!("{}. {}", heading(), action)))
                })
                .on_press(toggle)
                .child(head)
                .child(body)
        },
    )
}

/// Words the person wrote, in the Line or about a quote: read as Markdown with the line breaks they
/// typed, what they name as chips.
fn in_own_words(words: impl Fn() -> SharedString + Copy + 'static, on_ask: impl Fn(Quote) + Copy + 'static) -> View {
    let options = MarkdownOptions { preserve_line_breaks: true, ..MarkdownOptions::default() };
    quotable(
        numbered_code_blocks(words::reading(text_view(), words, options, Vec::new(), Fill::Bubble))
            .gap_1p5()
            .text_size(px(room::prose()))
            .line_height(px(room::prose_line()))
            .text_color(crate::ui::paint::FOREGROUND),
        words,
        on_ask,
    )
}

const QUICK_QUOTE_MAX_CHARS: usize = 280;

/// Normalizes a message into a concise quote snippet for touch swipe-to-quote: its words as they
/// read, as quoting selected words gives them. A message that is one picture or video stays intact.
fn quote_snippet(raw: &str) -> String {
    if Quote::from(raw).quoted_picture().is_some() {
        return raw.trim().to_owned();
    }
    let words = unmarked(raw);
    let joined = words.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= QUICK_QUOTE_MAX_CHARS {
        return joined;
    }
    let prefix: String = joined.chars().take(QUICK_QUOTE_MAX_CHARS - 1).collect();
    format!("{}\u{2026}", prefix.trim_end())
}

/// On touch devices, a short rightward swipe across a conversation turn (starting past the
/// leading 24pt edge so it never competes with `nav_stack` back-swipe) quotes the message into
/// the Line and springs back to rest.
pub(super) fn swipe_to_quote(
    content: View,
    words: impl Fn() -> SharedString + Copy + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    test_id: &'static str,
) -> View {
    if is_desktop() {
        return content;
    }
    let drag_x = animated_value(0.0);
    let dragging = signal(false);
    let slide = drag_x.node().interpolate(&[0.0, 64.0], &[0.0, 44.0]);
    let badge_opacity = drag_x.node().interpolate(&[8.0, 36.0], &[0.0, 1.0]);
    let badge_scale = drag_x.node().interpolate(&[8.0, 44.0], &[0.75, 1.0]);
    let badge = when(
        move || dragging.get(),
        move || {
            let icon_pill = view()
                .size(px(28.0))
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(crate::ui::paint::MUTED)
                .text_color(crate::ui::paint::FOREGROUND)
                .bind_opacity(&badge_opacity)
                .child(icon(Icon::Quote, 13.0));
            let icon_pill = if motion::is_reduced() { icon_pill } else { icon_pill.bind_scale(&badge_scale) };
            view()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .justify_center()
                .pl_1()
                .pointer_events(PointerEvents::None)
                .child(icon_pill)
        },
    );
    let body = view()
        .bind_translate_x(&slide)
        .test_id(test_id)
        .pan_values(Some(&drag_x), None)
        .pan_activation(
            PanActivation::default().direction(PanDirection::Right).active_offset_x(px(16.0)).fail_offset_y(px(10.0)),
        )
        .pan_enabled(move || !words().trim().is_empty())
        .on_pan_start(move |event: &PanEvent| {
            if event.origin.x.0 > 24.0 {
                dragging.set(true);
            }
        })
        .on_pan_end(move |event: &PanEvent| {
            dragging.set(false);
            let dx = event.value_x.unwrap_or(event.translation.x.0);
            if dx <= 0.0 || motion::is_reduced() {
                drag_x.set(0.0);
            } else {
                let _ = drag_x.spring(0.0, motion::swipe_spring(event.velocity_x));
            }
            if event.origin.x.0 <= 24.0 {
                return;
            }
            if motion::swipe_committed(event.cancelled, dx, event.velocity_x, 220.0, motion::SwipeRule::HORIZONTAL_ROW)
            {
                let snippet = quote_snippet(&untracked(words));
                if !snippet.is_empty() {
                    on_ask(Quote::from(snippet.as_str()));
                }
            }
        })
        .child(content);
    view().relative().child(badge).child(body)
}

/// A file or folder sent with a message that is not a picture, as its card names it.
fn sent_file(idx: usize, file: &SentFile) -> Along {
    match file {
        SentFile::Ready(file) => {
            let name = SharedString::from(file.name.clone());
            match file.place.as_str() {
                "" => {
                    let shown = if is_video(&name) { Shown::Video } else { Shown::File };
                    Along::file(format!("sent-file {idx} {}", file.name).into(), name, Some(file.bytes), shown)
                }
                _ => Along::folder(format!("sent-folder {idx} {}", file.name).into(), name),
            }
        }
        SentFile::Uploading { name, bytes, is_dir, uploading } => {
            let key: SharedString =
                if *is_dir { format!("sent-folder {idx} {name}") } else { format!("sent-file {idx} {name}") }.into();
            if *uploading {
                Along::uploading(key, name.clone())
            } else if *is_dir {
                Along::folder(key, name.clone())
            } else {
                let shown = if is_video(name) { Shown::Video } else { Shown::File };
                Along::file(key, name.clone(), *bytes, shown)
            }
        }
        SentFile::Pending { name } => {
            let key: SharedString = match name {
                Some(name) => format!("sent-file {idx} {name}").into(),
                None => format!("sent-pending {idx}").into(),
            };
            Along::pending(key, name.clone())
        }
    }
}

fn pointed_at(session: &Mention) -> Along {
    let under = match &session.on {
        Some(on) => tr_args_string("sessions.turn.said.session_on", &[("on", on)]),
        None => tr_string("sessions.turn.said.session"),
    };
    let key = format!("{}\n{}", session.title, session.on.as_deref().unwrap_or_default());
    Along { key: key.into(), name: session.title.clone().into(), under: under.into(), shown: Shown::Session }
}

const BUBBLE: f32 = 0.8;
/// A quote sent with a message, and what the person said about it under it. A picture quoted
/// shows small, opened by `on_look` when pressed.
fn sent_quote(
    quote: ReadSignal<(usize, Quote)>,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
) -> View {
    let words = move || SharedString::from(quote.with(|(_, quote)| quote.words.clone()));
    let reply = move || SharedString::from(quote.with(|(_, quote)| quote.reply.clone()));
    // A quote is known by its words, so what it quotes stays what it was.
    let picture = quote.with_untracked(|(_, quote)| {
        quote
            .quoted_picture()
            .map(|(name, at)| (SharedString::from(name.to_owned()), SharedString::from(at.to_owned())))
    });
    let role = quote.with_untracked(|(_, quote)| {
        quote
            .quoted_sidecar()
            .map(|(handle, body)| (SharedString::from(format!("@{handle}")), SharedString::from(unmarked(body))))
    });
    let shown = match (picture, role) {
        (Some((name, _)), _) if is_video(&name) => quoted_video(name),
        (Some((name, address)), _) => quoted_picture(name, address, on_look),
        (None, Some((handle, body))) => view()
            .border_l(px(3.0))
            .border_color(crate::ui::paint::BORDER)
            .pl_2p5()
            .gap_0p5()
            .child(label(handle, Type::Micro).font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND))
            .child(label(body, Type::Step).number_of_lines(2_u32).text_color(crate::ui::paint::MUTED_FG)),
        (None, None) => quoted(words),
    };
    let raised = Raised::provide();
    view()
        .z_index(move || raised.z_index())
        .gap_1p5()
        .child(shown)
        .child(when(move || quote.with(|(_, quote)| !quote.reply.is_empty()), move || in_own_words(reply, on_ask)))
}

/// A video quoted, shown as a compact pill beside the quote's rule instead of a broken image box.
fn quoted_video(name: SharedString) -> View {
    let pill = view()
        .max_w(px(240.0))
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_1p5()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Video, 14.0)))
        .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)));
    view().border_l(px(3.0)).border_color(crate::ui::paint::BORDER).pl_2p5().items_start().child(pill)
}

const THUMBNAIL: f32 = 64.0;

/// A picture quoted, small beside the quote's rule, opened by `on_look` when pressed.
fn quoted_picture(
    name: SharedString,
    address: SharedString,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
) -> View {
    let look = Rc::new({
        let (name, address) = (name.clone(), address.clone());
        move || on_look(vec![(name.clone(), address.clone())], 0)
    });
    let look_nav = Rc::clone(&look);
    let label_name = name.clone();
    let shot = nsh_base::button()
        .size(px(THUMBNAIL))
        .rounded(crate::ui::paint::CORNER_MD)
        .overflow_hidden()
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            let label = if label_name.is_empty() {
                tr("sessions.turn.said.quoted_picture")
            } else {
                tr_args("sessions.turn.said.quoted_picture_named", &[("name", &label_name)])
            };
            Some(label)
        })
        .on_press(move || look())
        .nav_focus_in_scope(10, 35, false, move || {
            look_nav();
            true
        })
        .child(image(ImageSrc::from(address)).size_full().object_fit(ResizeMode::Cover).fade_duration(180.0));
    view().border_l(px(3.0)).border_color(crate::ui::paint::BORDER).pl_2p5().items_start().child(shot)
}

fn sent_picture_label(name: &str, load: &PictureLoad) -> SharedString {
    match load {
        PictureLoad::Uploading { uploading: true, .. } => {
            if name.is_empty() {
                tr("sessions.turn.said.uploading_picture")
            } else {
                tr_args("sessions.turn.said.uploading_named", &[("name", &name)])
            }
        }
        PictureLoad::Uploading { uploading: false, .. } | PictureLoad::Pending => {
            if name.is_empty() {
                tr("sessions.turn.said.loading_picture")
            } else {
                tr_args("sessions.turn.said.loading_named", &[("name", &name)])
            }
        }
        PictureLoad::Ready(_) => {
            if name.is_empty() {
                tr("sessions.turn.said.look_picture")
            } else {
                tr_args("sessions.turn.look_at", &[("name", &name)])
            }
        }
    }
}

fn sent_picture_placeholder(failed: bool) -> View {
    let glyph = view()
        .size_full()
        .items_center()
        .justify_center()
        .text_color(crate::ui::paint::MUTED_FG)
        .style_when(move || failed, |s| s.opacity(0.55))
        .child(icon(Icon::Photo, 20.0));
    if failed || motion::is_reduced() {
        glyph
    } else {
        let pulse = motion();
        let _ = pulse.play(motion::glows());
        glyph.bind_motion(&pulse)
    }
}

fn sent_pictures(
    all: impl Fn() -> Vec<SentPicture> + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    ring: impl Fn() -> AnyElement + 'static,
) -> impl IntoElement {
    let keyed = move || all().into_iter().enumerate().collect::<Vec<_>>();
    let one = move |picture: ReadSignal<(usize, SentPicture)>, _| {
        let at = picture.with_untracked(|(at, _)| *at);
        let initial_local = picture.with_untracked(|(_, picture)| match &picture.load {
            PictureLoad::Uploading { local, .. } if !local.is_empty() => Some(local.clone()),
            PictureLoad::Uploading { .. } | PictureLoad::Pending | PictureLoad::Ready(_) => None,
        });
        let last_local = stored(initial_local);
        let ready_loaded = signal(false);
        let ready_failed = signal(false);
        let local_failed = signal(false);
        let ready_url = computed(move || {
            picture.with(|(_, picture)| match &picture.load {
                PictureLoad::Ready(address) => Some(address.clone()),
                PictureLoad::Uploading { local, .. } => {
                    if !local.is_empty() {
                        last_local.replace(Some(local.clone()));
                    }
                    None
                }
                PictureLoad::Pending => None,
            })
        });
        let is_uploading =
            move || picture.with(|(_, picture)| matches!(picture.load, PictureLoad::Uploading { uploading: true, .. }));
        let is_ready = move || ready_url.with(Option::is_some) && !ready_failed.get();
        let spoken = move || picture.with(|(_, picture)| sent_picture_label(&picture.name, &picture.load));
        let look = move || {
            let current = all();
            let Some(target) = current.get(at).and_then(SentPicture::ready_address).cloned() else {
                return;
            };
            let pairs: Vec<(SharedString, SharedString)> = current
                .into_iter()
                .filter_map(|picture| Some((picture.name.clone(), picture.ready_address()?.clone())))
                .collect();
            if let Some(pos) = pairs.iter().position(|(_, address)| *address == target) {
                on_look(pairs, pos);
            }
        };
        let local_src = computed(move || {
            let failed = ready_failed.get();
            if ready_loaded.get() && !failed {
                return None;
            }
            if failed || local_failed.get() {
                return None;
            }
            picture
                .with(|(_, picture)| match &picture.load {
                    PictureLoad::Uploading { local, .. } if !local.is_empty() => {
                        last_local.replace(Some(local.clone()));
                        Some(local.clone())
                    }
                    PictureLoad::Uploading { .. } | PictureLoad::Pending | PictureLoad::Ready(_) => None,
                })
                .or_else(|| last_local.get())
        });
        let show_under = computed(move || ready_failed.get() || !ready_loaded.get());
        let under = dynamic(move || {
            if !show_under.get() {
                return view().into_element();
            }
            let failed = ready_failed.get();
            match local_src.get() {
                Some(src) => untracked(|| {
                    view()
                        .absolute()
                        .inset_0()
                        .child(
                            image(ImageSrc::from(src))
                                .size_full()
                                .object_fit(ResizeMode::Cover)
                                .fade_duration(0.0)
                                .on_error(move |_: &str| local_failed.set(true)),
                        )
                        .into_element()
                }),
                None => {
                    untracked(|| view().absolute().inset_0().child(sent_picture_placeholder(failed)).into_element())
                }
            }
        });
        let remote = dynamic(move || {
            let Some(url) = ready_url.get() else {
                return view().into_element();
            };
            untracked(|| {
                ready_loaded.set(false);
                ready_failed.set(false);
                view()
                    .absolute()
                    .inset_0()
                    .child(
                        image(ImageSrc::from(url))
                            .size_full()
                            .object_fit(ResizeMode::Cover)
                            .fade_duration(if motion::is_reduced() { 0.0 } else { 180.0 })
                            .on_load(move |_: &Size<DevicePixels>| ready_loaded.set(true))
                            .on_error(move |_: &str| ready_failed.set(true)),
                    )
                    .into_element()
            })
        });
        let upload_overlay = view()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .bg(|| theme().background.opacity(0.52))
            .pointer_events(PointerEvents::None)
            .transition_opacity()
            .duration(if motion::is_reduced() { 0.0 } else { motion::INSTANT })
            .ease_out()
            .style_when(move || !is_uploading(), |s| s.opacity(0.0))
            .child(when(is_uploading, || muted_ring(18.0)));
        let look = Rc::new(look);
        let look_nav = Rc::clone(&look);
        nsh_base::button()
            .relative()
            .size(px(THUMBNAIL))
            .rounded(crate::ui::paint::CORNER_MD)
            .overflow_hidden()
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::MUTED)
            .focus_visible(focus_ring)
            .disabled(move || !is_ready())
            .accessibility_label(move || Some(spoken()))
            .on_press(move || look())
            .nav_focus_in_scope_when(10, 35, false, is_ready, move || {
                look_nav();
                true
            })
            .child(under)
            .child(remote)
            .child(upload_overlay)
    };
    when(
        move || !all().is_empty(),
        move || {
            view()
                .flex_row()
                .flex_wrap()
                .justify_end()
                .gap_1p5()
                .max_w(relative(BUBBLE))
                .child(each(keyed, |(at, picture): &(usize, SentPicture)| (*at, picture.name.clone()), one))
                .child(ring())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_snippet_collapses_whitespace_and_truncates_cleanly() {
        assert_eq!(quote_snippet("  First line\n\n  second   line  "), "First line second line");
        let long = "word ".repeat(80);
        let clipped = quote_snippet(&long);
        assert!(clipped.ends_with('\u{2026}'));
        assert!(clipped.chars().count() <= QUICK_QUOTE_MAX_CHARS);
    }

    #[test]
    fn quote_snippet_reads_without_markup_and_keeps_a_lone_picture() {
        assert_eq!(
            quote_snippet("**Fixed** in [PR #884](https://github.com/tacshi/Icebow/pull/884):\n\n- `said.rs`"),
            "Fixed in PR #884: said.rs"
        );
        let picture = "![The chip](<icebow:shown/the%20chip.png>)";
        assert_eq!(quote_snippet(picture), picture);
        let long_video = format!(
            "![{}](<icebow:3ca9dcbbdde78ba4/{}>)",
            "ScreenRecording_01-02-2027 00-56-23_1.mp4",
            "a".repeat(260) + ".mp4"
        );
        assert_eq!(quote_snippet(&long_video), long_video, "media quote URLs must never truncate");
    }

    #[test]
    fn a_sent_video_card_can_be_quoted_and_renders_as_a_video_quote_pill() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn VideoQuoteHarness() -> impl IntoElement {
            let quoted_out = signal(String::new());
            let body = move || {
                let msg = move || {
                    let video = icebow_proto::HandedFile {
                        name: "ScreenRecording_01-02-2027 00-56-23_1.mp4".into(),
                        bytes: 4_400_000,
                        at: "3ca9dcbbdde78ba4".into(),
                        place: String::new(),
                    };
                    let expected = Quote::picture(&video.name, &video.in_words());
                    Said { files: vec![SentFile::Ready(video)], about: vec![expected], ..Said::default() }
                };
                let on_ask = move |q: Quote| quoted_out.set(q.words);
                view()
                    .w(px(390.0))
                    .child(said(msg, || false, false, on_ask, |_, _| {}, view(), signal(false)))
                    .child(text(move || format!("asked:{}", quoted_out.get())))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut config = EngineConfig::new(Root::of::<VideoQuoteHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(420.0), Points(360.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:quote-sent-video").unwrap();
        app.press("id:quote-sent-video").unwrap();
        app.wait_for(
            "text:asked:![ScreenRecording_01-02-2027 00-56-23_1.mp4](<icebow:3ca9dcbbdde78ba4/ScreenRecording_01-02-2027%2000-56-23_1.mp4>)",
        )
        .unwrap();
    }

    #[test]
    fn a_sidecars_quoted_reply_reads_without_markup() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn SidecarQuoteHarness() -> impl IntoElement {
            let body = || {
                let review = "**Request changes on [PR #884](https://github.com/tacshi/Icebow/pull/884).** The `id`s";
                let msg = move || Said { about: vec![Quote::sidecar("codex", review)], ..Said::default() };
                view().w(px(480.0)).child(said(msg, || false, false, |_| {}, |_, _| {}, view(), signal(false)))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut config = EngineConfig::new(Root::of::<SidecarQuoteHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(600.0), Points(320.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:@codex").unwrap();
        app.wait_for("text:Request changes on PR #884. The ids").unwrap();
    }

    #[test]
    fn sent_file_keys_stay_stable_across_uploading_and_ready_states() {
        let uploading =
            SentFile::Uploading { name: "spec.pdf".into(), bytes: Some(2_400), is_dir: false, uploading: true };
        let ready = SentFile::Ready(icebow_proto::HandedFile {
            name: "spec.pdf".into(),
            bytes: 2_400,
            at: "a1".into(),
            place: String::new(),
        });
        assert_eq!(sent_file(0, &uploading).key, sent_file(0, &ready).key);
        assert_eq!(sent_file(0, &uploading).shown, Shown::Uploading);
        assert_eq!(sent_file(0, &ready).shown, Shown::File);

        assert_eq!(
            sent_picture_label(
                "Pasted image.png",
                &PictureLoad::Uploading { local: "/tmp/a.png".into(), uploading: true }
            ),
            "Uploading Pasted image.png"
        );
        assert_eq!(sent_picture_label("", &PictureLoad::Pending), "Loading picture");
        assert_eq!(
            sent_picture_label("Pasted image.png", &PictureLoad::Ready("http://h/a.png".into())),
            "Look at Pasted image.png"
        );
    }

    #[test]
    fn plugin_message_renders_quiet_eyebrow_and_strips_raw_prefix() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        use crate::ui::icons::ProviderLogo;

        #[component]
        fn PluginSaidHarness() -> impl IntoElement {
            let body = || {
                provide_context(PluginEmblems::new(|id| match id {
                    "discord" => Some((Emblem::Logo(ProviderLogo::Discord), SharedString::from("Discord"))),
                    _ => None,
                }));
                let msg = || Said { text: "[Plugin `discord`]\n\nCan you hear me?".into(), ..Said::default() };
                view().w(px(480.0)).child(said(msg, || true, false, |_| {}, |_, _| {}, view(), signal(false)))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut config = EngineConfig::new(Root::of::<PluginSaidHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(600.0), Points(320.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:said-plugin-eyebrow").unwrap();
        app.wait_for("text:/via Discord/").unwrap();
        app.wait_for("text:/Can you hear me\\?/").unwrap();
        assert_eq!(app.screen().count("text:/\\[Plugin/").unwrap(), 0, "raw [Plugin ...] prefix must never render");
    }

    #[test]
    fn what_a_bubble_holds_sits_evenly_between_its_top_and_bottom() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn EvenSaidHarness() -> impl IntoElement {
            let body = || {
                let words = || Said { text: "Look at `Leaflet` if necessary".into(), ..Said::default() };
                let quote = || Said {
                    about: vec![Quote { words: "Provider resolution".into(), ..Quote::default() }],
                    ..Said::default()
                };
                let one = |id, of: fn() -> Said| {
                    view().test_id(id).child(said(of, || false, false, |_| {}, |_, _| {}, view(), signal(false)))
                };
                view().w(px(480.0)).child(one("words", words)).child(one("quote", quote))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut config = EngineConfig::new(Root::of::<EvenSaidHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(600.0), Points(320.0));
        let mut app = Headless::start(config).unwrap();
        for (message, held) in [("words", "text:/Leaflet/"), ("quote", "text:/Provider resolution/")] {
            app.wait_for(held).unwrap();
            let bubble = app.screen().layout(&format!("id:{message} >> id:said-bubble")).unwrap().unwrap().bounds;
            let held = app.screen().layout(held).unwrap().unwrap().bounds;
            let above = held.origin.y.0 - bubble.origin.y.0;
            let below = bubble.size.height.0 - above - held.size.height.0;
            assert!((above - below).abs() <= 0.5, "{message}: {above} above, {below} below: {held:?} in {bubble:?}");
        }
    }

    #[test]
    fn scheduled_opening_message_renders_eyebrow_collapsible_previous_run_and_strips_check_instruction() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn ScheduledSaidHarness() -> impl IntoElement {
            let body = || {
                provide_context(ScheduledTurnContext {
                    info: Rc::new(|| {
                        Some(ScheduledTurnInfo { cadence: Some(SharedString::from("Every 3 hours")), plugin: None })
                    }),
                    open_settings: None,
                });
                let opening = || {
                    Said {
                    text: "[Previous scheduled run (11h ago): Only a flaky test failed, already fixed in PR #813.]\n\n\
                           Find out why main checks failed.\n\n\
                           [Scheduled check: if everything is clear and needs no attention, call `schedule_status` with `quiet: true` and a one-sentence `summary` before finishing.]"
                        .into(),
                    ..Said::default()
                }
                };
                let follow_up = || Said { text: "Also check Windows.".into(), ..Said::default() };
                view()
                    .w(px(520.0))
                    .gap_3()
                    .child(said(opening, || true, false, |_| {}, |_, _| {}, view(), signal(false)))
                    .child(said(follow_up, || false, false, |_| {}, |_, _| {}, view(), signal(false)))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut config = EngineConfig::new(Root::of::<ScheduledSaidHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(620.0), Points(420.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:said-schedule-eyebrow").unwrap();
        app.wait_for("id:said-previous-run").unwrap();
        app.wait_for("text:/Scheduled/").unwrap();
        app.wait_for("text:/Every 3 hours/").unwrap();
        app.wait_for("text:/Previous run · 11 h ago/").unwrap();
        app.wait_for("text:/Find out why main checks failed\\./").unwrap();
        app.wait_for("text:/Also check Windows\\./").unwrap();
        assert_eq!(
            app.screen().count("id:said-schedule-eyebrow").unwrap(),
            1,
            "only the opening turn gets the eyebrow"
        );
        assert_eq!(
            app.screen().count("text:/\\[Previous scheduled run/").unwrap(),
            0,
            "raw [Previous scheduled run ...] wire text must never render"
        );
        assert_eq!(
            app.screen().count("text:/\\[Scheduled check:/").unwrap(),
            0,
            "raw [Scheduled check: ...] machine instruction must never render"
        );
        // Pressing the collapsible strip toggles expanded state cleanly.
        app.press("id:said-previous-run").unwrap();
        app.wait_for("label:/Hide previous run summary/").unwrap();
    }

    #[test]
    fn previous_run_strip_localizes_relative_age_and_forks_omit_scheduled_eyebrow() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        use crate::i18n::{AppLanguage, apply_language, ensure_registered};

        #[component]
        fn ForkedLocalizedHarness() -> impl IntoElement {
            ensure_registered();
            apply_language(AppLanguage::ZhHans, true);
            let body = || {
                // Forked session: `ScheduledTurnContext` reports `None` because the fork dropped
                // schedule provenance, even though the copied opening message still carries the
                // bracketed previous-run note and quiet-check instruction.
                provide_context(ScheduledTurnContext { info: Rc::new(|| None), open_settings: None });
                let opening = || Said {
                    text: "[Previous scheduled run (11h ago): Opened a fix in [PR #813]\n\nWindows is still red.]\n\n\
                               Check main's checks.\n\n\
                               [Scheduled check: if everything is clear, call `schedule_status` with `quiet: true`.]"
                        .into(),
                    ..Said::default()
                };
                view().w(px(520.0)).child(said(opening, || true, false, |_| {}, |_, _| {}, view(), signal(false)))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut config = EngineConfig::new(Root::of::<ForkedLocalizedHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(620.0), Points(360.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:said-previous-run").unwrap();
        app.wait_for("text:/上次运行 · 11 小时前/").unwrap();
        app.wait_for("text:/Check main's checks\\./").unwrap();
        assert_eq!(
            app.screen().count("id:said-schedule-eyebrow").unwrap(),
            0,
            "a forked session must not show the Scheduled eyebrow"
        );
        assert_eq!(
            app.screen().count("text:/11h ago/").unwrap(),
            0,
            "previous-run age must be localized rather than left in English"
        );
        assert_eq!(
            app.screen().count("text:/Windows is still red\\.\\]/").unwrap(),
            0,
            "multi-paragraph previous-run summary with [PR #813] must not leak into the bubble"
        );
    }
}
