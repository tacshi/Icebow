use crate::i18n::{tr_args_string, tr_string};
use std::path::PathBuf;

use icebow_proto::{HostActivity, SessionId};
use nsh_core::prelude::*;

use crate::ui::{
    button::{focus_ring, mobile_hit_slop},
    motion, room,
    status::{live_globe, live_screen},
    text::{Type, label},
    tokens::{self, Ink},
};

/// Which kind of external control is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GlowKind {
    /// The computer's screen, mouse, or keyboard is actively being driven.
    Computer,
    Browser,
}

impl GlowKind {
    fn text_ink(self) -> Ink {
        match self {
            GlowKind::Computer => Ink::AttentionText,
            GlowKind::Browser => Ink::Live,
        }
    }
}

/// Resolved activity indicator state across connected hosts for the compact status pill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveGlow {
    pub kind: GlowKind,
    pub text: SharedString,
    pub target: Option<(PathBuf, SessionId)>,
}

/// Snapshot of one host's live activity used to resolve the status pill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostGlowInput {
    pub home: PathBuf,
    pub computer_name: SharedString,
    pub elsewhere: bool,
    pub activity: HostActivity,
}

/// Resolves the highest-priority active glow across all hosts.
///
/// Computer/screen control takes precedence over browser usage, and this computer takes
/// precedence over paired remote computers when both are active.
pub(crate) fn resolve_glow(hosts: &[HostGlowInput], many_hosts: bool) -> Option<ActiveGlow> {
    let pick_computer = hosts.iter().filter(|host| host.activity.computer).min_by_key(|host| host.elsewhere);
    if let Some(host) = pick_computer {
        let mut text = match (&host.activity.computer_session, host.activity.computer_device.as_deref()) {
            (Some(id), _) => tr_args_string("app.widgets_glow.using_screen_where", &[("where", &id.0)]),
            (None, Some(device)) if !device.is_empty() => {
                tr_args_string("app.widgets_glow.device_using_screen", &[("device", &device)])
            }
            _ => tr_string("app.widgets_glow.using_screen"),
        };
        if many_hosts && host.elsewhere && !host.computer_name.is_empty() {
            text = tr_args_string("i18n_fixes.what_on_host", &[("what", &text), ("host", &host.computer_name)]);
        }
        let target = host.activity.computer_session.clone().map(|id| (host.home.clone(), id));
        return Some(ActiveGlow { kind: GlowKind::Computer, text: text.into(), target });
    }

    let pick_browser =
        hosts.iter().filter(|host| !host.activity.browser_sessions.is_empty()).min_by_key(|host| host.elsewhere);
    if let Some(host) = pick_browser {
        let count = host.activity.browser_sessions.len();
        let mut text = if count == 1 {
            tr_args_string("app.widgets_glow.using_browser_where", &[("where", &host.activity.browser_sessions[0].0)])
        } else {
            tr_args_string("app.widgets_glow.using_browser_count_sessions", &[("count", &count)])
        };
        if many_hosts && host.elsewhere && !host.computer_name.is_empty() {
            text = tr_args_string("i18n_fixes.what_on_host", &[("what", &text), ("host", &host.computer_name)]);
        }
        let target = host.activity.browser_sessions.first().cloned().map(|id| (host.home.clone(), id));
        return Some(ActiveGlow { kind: GlowKind::Browser, text: text.into(), target });
    }

    None
}

/// What an agent is using now, said in a row at the foot of the window: pressed, it opens the
/// session that uses it.
pub(crate) fn activity_row(
    active: impl Fn() -> Option<ActiveGlow> + Copy + 'static,
    on_open: impl Fn(PathBuf, SessionId) + Copy + 'static,
) -> impl IntoElement {
    let current = computed(active);
    when(
        move || current.with(Option::is_some),
        move || {
            let arrives = motion().entering(motion::line_arrives());
            let kind = computed(move || current.with(|g| g.as_ref().map_or(GlowKind::Browser, |g| g.kind)));
            let clickable = computed(move || current.with(|g| g.as_ref().is_some_and(|g| g.target.is_some())));
            let said = move || {
                let mark = dynamic(move || {
                    let active_kind = kind.get();
                    untracked(|| match active_kind {
                        GlowKind::Computer => live_screen(Ink::AttentionText, 14.0).into_element(),
                        GlowKind::Browser => live_globe(Ink::Live, 13.0).into_element(),
                    })
                });
                let words = label(
                    move || current.with(|g| g.as_ref().map_or_else(SharedString::default, |g| g.text.clone())),
                    Type::Meta,
                )
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(move || tokens::ink(kind.get().text_ink()));
                view().flex_row().items_center().gap_1p5().flex_shrink(1.0).min_w(px(0.0)).child(mark).child(words)
            };
            let height = if room::fingers() { 32.0 } else { 28.0 };
            let row = dynamic(move || {
                let is_clickable = clickable.get();
                untracked(|| {
                    if !is_clickable {
                        return said().px_2p5().into_element();
                    }
                    nsh_base::button()
                        .flex_row()
                        .items_center()
                        .max_w(relative(1.0))
                        .min_h(px(height - 4.0))
                        .px_2p5()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .hit_slop(mobile_hit_slop(height, room::touch_target()))
                        .hover(|s| s.bg(crate::ui::paint::MUTED))
                        .active(|s| s.bg(crate::ui::paint::BORDER))
                        .focus_visible(focus_ring)
                        .transition_all()
                        .duration(motion::INSTANT)
                        .ease_out()
                        .on_press(move || {
                            if let Some((home, id)) = current.with_untracked(|g| g.as_ref()?.target.clone()) {
                                on_open(home, id);
                            }
                        })
                        .child(said())
                        .into_element()
                })
            });
            view()
                .bind_motion(&arrives)
                .test_id("activity-row")
                .flex_row()
                .items_center()
                .justify_center()
                .min_h(px(height))
                .px_3()
                .border_t(px(1.0))
                .border_color(crate::ui::paint::BORDER)
                .child(row)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(
        name: &str,
        elsewhere: bool,
        computer: bool,
        computer_session: Option<&str>,
        computer_device: Option<&str>,
        browsers: &[&str],
    ) -> HostGlowInput {
        HostGlowInput {
            home: PathBuf::from(format!("/tmp/{name}")),
            computer_name: name.to_owned().into(),
            elsewhere,
            activity: HostActivity {
                computer,
                computer_session: computer_session.map(|id| SessionId(id.to_owned())),
                computer_device: computer_device.map(str::to_owned),
                browser_sessions: browsers.iter().map(|id| SessionId((*id).to_owned())).collect(),
            },
        }
    }

    #[test]
    fn computer_takes_priority_over_browser_and_local_over_remote() {
        let hosts =
            vec![host("Studio", true, true, Some("w9"), None, &[]), host("MacBook", false, false, None, None, &["w2"])];
        let glow = resolve_glow(&hosts, true).unwrap();
        assert_eq!(glow.kind, GlowKind::Computer);
        assert_eq!(glow.text, "Using screen \u{b7} w9 on Studio");

        let both_computer = vec![
            host("Studio", true, true, Some("w9"), None, &[]),
            host("MacBook", false, true, Some("w1"), None, &[]),
        ];
        let glow = resolve_glow(&both_computer, true).unwrap();
        assert_eq!(glow.kind, GlowKind::Computer);
        assert_eq!(glow.text, "Using screen \u{b7} w1");
    }

    #[test]
    fn remote_device_displays_device_name_using_screen() {
        let local = vec![host("MacBook", false, true, None, Some("iPad"), &[])];
        let glow = resolve_glow(&local, false).unwrap();
        assert_eq!(glow.kind, GlowKind::Computer);
        assert_eq!(glow.text, "iPad using screen");
        assert_eq!(glow.target, None);

        let remote = vec![host("Studio", true, true, None, Some("iPad"), &[])];
        let glow = resolve_glow(&remote, true).unwrap();
        assert_eq!(glow.kind, GlowKind::Computer);
        assert_eq!(glow.text, "iPad using screen on Studio");
        assert_eq!(glow.target, None);

        let fallback = vec![host("MacBook", false, true, None, None, &[])];
        let glow = resolve_glow(&fallback, false).unwrap();
        assert_eq!(glow.text, "Using screen");
    }

    #[test]
    fn browser_activity_formats_single_and_multiple_sessions() {
        let single = vec![host("MacBook", false, false, None, None, &["w4"])];
        let glow = resolve_glow(&single, false).unwrap();
        assert_eq!(glow.kind, GlowKind::Browser);
        assert_eq!(glow.text, "Using browser \u{b7} w4");

        let multi = vec![host("MacBook", false, false, None, None, &["w4", "w7"])];
        let glow = resolve_glow(&multi, false).unwrap();
        assert_eq!(glow.kind, GlowKind::Browser);
        assert_eq!(glow.text, "Using browser \u{b7} 2 sessions");
    }

    #[test]
    fn what_an_agent_uses_is_said_under_all_that_is_pressed_and_gives_way_to_the_keyboard() -> Result<(), String> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::ui::{BAR, Top, frame, leave_room_underneath, provide_window_status};

        #[component]
        fn UsedBench() -> impl IntoElement {
            leave_room_underneath();
            let opened = signal(SharedString::from("none"));
            provide_window_status(move || {
                let using = || {
                    let browser =
                        HostActivity { browser_sessions: vec![SessionId("w4".into())], ..HostActivity::default() };
                    let host = HostGlowInput {
                        home: PathBuf::new(),
                        computer_name: "Mac".into(),
                        elsewhere: false,
                        activity: browser,
                    };
                    resolve_glow(&[host], false)
                };
                activity_row(using, move |_, id| opened.set(id.0.into()))
            });
            let shell = move || {
                let page = view().flex_1().child(label(move || format!("opened:{}", opened.get()), Type::Body));
                let foot = view().h(px(72.0)).test_id("composer");
                let cover = when(
                    move || opened.with(|id| id.as_str() == "w4"),
                    || view().absolute().inset_0().test_id("cover").bg(crate::ui::paint::CARD),
                );
                let top = if is_desktop() { Top::Own(view().h(px(BAR))) } else { Top::System };
                frame(top, page, None::<View>, || true, None::<View>, || false, None::<View>, foot, cover)
            };
            if is_desktop() {
                nsh_core::element::desktop::window().id("main").open(true).content(shell).into_element()
            } else {
                shell().into_element()
            }
        }

        let start = |os: Os, width: f32, typing: f32| {
            let mut config = EngineConfig::new(Root::of::<UsedBench>());
            config.environment.os = os;
            config.environment.keyboard_height = Points(typing);
            if os == Os::Ios {
                config.environment.safe_area.bottom = Points(34.0);
            }
            config.viewport = Size::new(Points(width), Points(800.0));
            Headless::start(config).map_err(|e| e.to_string())
        };
        for (os, width, foot) in [(Os::MacOs, 1200.0, 800.0), (Os::MacOs, 320.0, 800.0), (Os::Ios, 390.0, 766.0)] {
            let mut app = start(os, width, 0.0)?;
            app.wait_for("text:Using browser \u{b7} w4")?;
            let at = |id: &str| -> Result<(f32, f32), String> {
                let b = app.screen().layout(id)?.ok_or_else(|| format!("no {id}"))?.bounds;
                Ok((b.origin.y.0, b.origin.y.0 + b.size.height.0))
            };
            let (row, composer) = (at("id:activity-row")?, at("id:composer")?);
            assert!(composer.1 <= row.0, "{width}: the composer is above it: {composer:?} {row:?}");
            assert!((row.1 - foot).abs() < 0.5, "{width}: it is at the foot, clear of the home bar: {row:?}");
            app.press("text:Using browser \u{b7} w4")?;
            app.wait_for("text:opened:w4")?;
            // What opens over the page, as Settings does, lies over the row with the rest of it.
            app.wait_for("id:cover")?;
            let at = |id: &str| -> Result<f32, String> {
                let b = app.screen().layout(id)?.ok_or_else(|| format!("no {id}"))?.bounds;
                Ok(b.origin.y.0 + b.size.height.0)
            };
            let (row, cover) = (at("id:activity-row")?, at("id:cover")?);
            assert!(cover >= row, "{width}: a cover reaches the foot of the window: {cover} {row}");
            assert!(app.press("text:Using browser \u{b7} w4").is_err(), "{width}: and takes the presses there");
        }
        let mut typing = start(Os::Ios, 390.0, 300.0)?;
        typing.wait_for("id:composer")?;
        assert_eq!(typing.screen().count("text:Using browser \u{b7} w4")?, 0, "what is typed has its room");
        Ok(())
    }
}
