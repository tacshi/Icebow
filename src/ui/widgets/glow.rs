use crate::i18n::{tr_args_string, tr_string};
use std::path::PathBuf;

use icebow_proto::{HostActivity, SessionId};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::ui::{
    layout::BAR,
    motion,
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
    fn ink(self) -> Ink {
        match self {
            GlowKind::Computer => Ink::Attention,
            GlowKind::Browser => Ink::Live,
        }
    }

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

pub(crate) fn border_glow(
    active: impl Fn() -> Option<ActiveGlow> + Copy + 'static,
    on_open: impl Fn(PathBuf, SessionId) + Copy + 'static,
) -> impl IntoElement {
    let current = computed(active);
    let frame_motion = motion();
    let shown = signal(false);
    effect(move || {
        let is_on = current.with(Option::is_some);
        if is_on && !shown.get_untracked() {
            shown.set(true);
            if !reduce_motion() {
                let _ = frame_motion.play(motion::line_arrives());
            }
        } else if !is_on && shown.get_untracked() {
            shown.set(false);
        }
    });

    when(
        move || current.with(Option::is_some),
        move || {
            let kind = computed(move || current.with(|g| g.as_ref().map_or(GlowKind::Browser, |g| g.kind)));
            let clickable = computed(move || current.with(|g| g.as_ref().and_then(|g| g.target.clone()).is_some()));
            let pill = dynamic(move || {
                let is_clickable = clickable.get();
                untracked(|| {
                    let live_mark = dynamic(move || {
                        let active_kind = kind.get();
                        untracked(|| match active_kind {
                            GlowKind::Computer => live_screen(Ink::AttentionText, 14.0).into_element(),
                            GlowKind::Browser => live_globe(Ink::Live, 13.0).into_element(),
                        })
                    });
                    let text_el = label(
                        move || current.with(|g| g.as_ref().map_or_else(SharedString::default, |g| g.text.clone())),
                        Type::Meta,
                    )
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(move || tokens::ink(kind.get().text_ink()))
                    .number_of_lines(1);

                    if is_clickable {
                        nsh_base::button()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .max_w(relative(1.0))
                            .overflow_hidden()
                            .px_2p5()
                            .py_1()
                            .rounded_full()
                            .bg(crate::ui::paint::POPOVER)
                            .border_1()
                            .border_color(move || tokens::ink(kind.get().ink()))
                            .shadow_md()
                            .pointer_events(PointerEvents::Auto)
                            .hover(|s| s.bg(|| theme().accent))
                            .active(|s| s.scale(motion::press_scale(false)))
                            .focus_visible(crate::ui::button::focus_ring)
                            .transition_all()
                            .duration(motion::INSTANT)
                            .ease_out()
                            .on_press(move || {
                                if let Some((home, id)) =
                                    current.with_untracked(|g| g.as_ref().and_then(|g| g.target.clone()))
                                {
                                    on_open(home, id);
                                }
                            })
                            .child(live_mark)
                            .child(text_el)
                            .into_element()
                    } else {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .max_w(relative(1.0))
                            .overflow_hidden()
                            .px_2p5()
                            .py_1()
                            .rounded_full()
                            .bg(crate::ui::paint::POPOVER)
                            .border_1()
                            .border_color(move || tokens::ink(kind.get().ink()))
                            .shadow_md()
                            .child(live_mark)
                            .child(text_el)
                            .into_element()
                    }
                })
            });

            let above = crate::ui::room_above();
            let fallback_bar = if os() == nsh_core::platform::Os::Android { 56.0 } else { 48.0 };
            let pill_top = move || {
                if is_desktop() {
                    px(BAR + 6.0)
                } else {
                    let bar_h = above();
                    px((if bar_h > 0.0 { bar_h } else { fallback_bar }) + 6.0)
                }
            };
            view().bind_motion(&frame_motion).absolute().inset_0().pointer_events(PointerEvents::BoxNone).child(
                view()
                    .absolute()
                    .style_with(move |s| s.top(pill_top()))
                    .left_0()
                    .right_0()
                    .px_3()
                    .pt_safe_area()
                    .items_center()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(pill),
            )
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
}
