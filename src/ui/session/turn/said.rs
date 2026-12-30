use crate::ui::room;
use std::rc::Rc;

use icebow_proto::{Mention, Quote};
use nsh_base::{text_view, text_view::MarkdownOptions, theme};
use nsh_core::{ResizeMode, element::ImageSrc, prelude::*};

use super::{
    Marks,
    plugin_card::PluginEmblems,
    prose::{Raised, numbered_code_blocks, quotable},
    words,
};
use crate::{
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    timeline::{PictureLoad, Said, SentFile, SentPicture, is_video},
    ui::{
        button::{NavFocusable, focus_ring},
        icons::{Emblem, Icon, emblem_of, icon},
        line::{Along, Fill, Shown, went_along},
        motion,
        status::muted_ring,
        text::{STRONG, Type, label, quoted},
        tokens::{self, Ink},
    },
};

pub(super) fn said(
    of: impl Fn() -> Said + Copy + 'static,
    animate_enter: bool,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    acts: View,
    shown: Signal<bool>,
) -> impl IntoElement {
    let raw_words = move || of().text;
    let about = move || of().about;
    let from = move || of().from;
    let plugin_id = move || {
        from().is_none().then(|| {
            let raw = raw_words();
            icebow_proto::parse_plugin_message(&raw).map(|(id, _)| SharedString::from(id.to_owned()))
        })?
    };
    let words = move || {
        let raw = raw_words();
        if from().is_none()
            && let Some((_, body)) = icebow_proto::parse_plugin_message(&raw)
        {
            return SharedString::from(body.to_owned());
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
    let has_bubble = move || !words().trim().is_empty() || !about().is_empty();
    let raised = Raised::provide();
    let marks = Marks::current();
    let bubble = when(has_bubble, move || {
        let raised = Raised::provide();
        view()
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
    let plugin_eyebrow = when(
        move || plugin_id().is_some(),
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
    let ready_acts = view().style_when(is_sending, |s| s.hidden()).child(acts);
    let should_enter = animate_enter || untracked(is_sending);
    let turn = view()
        .group()
        .items_end()
        .gap_1p5()
        .pt_1()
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
        .child(plugin_eyebrow)
        .child(sent_pictures(move || of().pictures, on_look, ring))
        .child(
            view()
                .max_w_full()
                .style_when(move || along().is_empty(), |s| s.hidden())
                .child(went_along(along))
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
    let row = swipe_to_quote(turn, words, on_ask, "swipe-quote-said").z_index(move || raised.z_index());
    match marks {
        Some(marks) => marks.place(row),
        None => row,
    }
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

/// Normalizes a message into a concise quote snippet for touch swipe-to-quote.
fn quote_snippet(raw: &str) -> String {
    let joined = raw.split_whitespace().collect::<Vec<_>>().join(" ");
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
            .map(|(handle, body)| (SharedString::from(format!("@{handle}")), SharedString::from(body.to_owned())))
    });
    let shown = match (picture, role) {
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
                view().w(px(480.0)).child(said(msg, false, |_| {}, |_, _| {}, view(), signal(false)))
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
}
