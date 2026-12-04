//! Perimeter window glow and compact status pill when an agent or remote device is driving
//! the computer's screen or an `agent-browser` instance.

use std::{path::PathBuf, sync::OnceLock};

use gannet_proto::{HostActivity, SessionId};
use nsh_base::theme;
use nsh_core::{
    desktop::WindowMode,
    element::desktop::current_window,
    platform::Os,
    prelude::*,
    shader::Shader,
};

use super::{
    icons::{Icon, icon_of},
    layout::BAR,
    motion,
    status::tidal_drop,
    text::{Type, label},
    tokens::{self, Ink},
};

/// Which kind of external control is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GlowKind {
    /// The computer's screen, mouse, or keyboard is actively being driven.
    Computer,
    /// One or more sessions are running an active `agent-browser` instance.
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

    fn glyph(self) -> Icon {
        match self {
            GlowKind::Computer => Icon::Screen,
            GlowKind::Browser => Icon::External,
        }
    }
}

/// Resolved glow state across connected hosts for the app window border and status pill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveGlow {
    pub kind: GlowKind,
    pub text: SharedString,
    pub target: Option<(PathBuf, SessionId)>,
}

/// Snapshot of one host's live activity used to resolve the app-wide border glow.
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
        let mut text = match &host.activity.computer_session {
            Some(id) => format!("Using screen \u{b7} {}", id.0),
            None => "Using screen".to_owned(),
        };
        if many_hosts && host.elsewhere && !host.computer_name.is_empty() {
            text.push_str(&format!(" on {}", host.computer_name));
        }
        let target = host.activity.computer_session.clone().map(|id| (host.home.clone(), id));
        return Some(ActiveGlow { kind: GlowKind::Computer, text: text.into(), target });
    }

    let pick_browser =
        hosts.iter().filter(|host| !host.activity.browser_sessions.is_empty()).min_by_key(|host| host.elsewhere);
    if let Some(host) = pick_browser {
        let count = host.activity.browser_sessions.len();
        let mut text = if count == 1 {
            format!("Using browser \u{b7} {}", host.activity.browser_sessions[0].0)
        } else {
            format!("Using browser \u{b7} {count} sessions")
        };
        if many_hosts && host.elsewhere && !host.computer_name.is_empty() {
            text.push_str(&format!(" on {}", host.computer_name));
        }
        let target = host.activity.browser_sessions.first().cloned().map(|id| (host.home.clone(), id));
        return Some(ActiveGlow { kind: GlowKind::Browser, text: text.into(), target });
    }

    None
}

const EDGE_GLOW_WGSL: &str = r#"
struct Uniforms {
    color: vec4f,
    radius: f32,
};

fn shade(uv: vec2f) -> vec4f {
    let size = max(nsh.size, vec2f(1.0, 1.0));
    let pos = uv * size;
    let half_size = size * 0.5;
    let rad = clamp(uniforms.radius, 0.0, min(half_size.x, half_size.y));
    let p = abs(pos - half_size) - (half_size - vec2f(rad, rad));
    let sdf = length(max(p, vec2f(0.0, 0.0))) + min(max(p.x, p.y), 0.0) - rad;
    let d_edge = max(-sdf, 0.0);

    let centered = uv - vec2f(0.5, 0.5);
    let angle = atan2(centered.y, centered.x);
    let phase = nsh.time * 2.2439948;
    let wave = 0.72 + 0.28 * (0.5 + 0.5 * sin(angle * 2.0 - phase));

    let rim = (1.0 - smoothstep(1.2, 2.6, d_edge)) * 0.85;
    let bloom = exp(-d_edge * 0.22) * 0.34;
    let alpha = clamp((rim + bloom) * wave, 0.0, 1.0);
    return vec4f(uniforms.color.rgb, uniforms.color.a * alpha);
}
"#;

fn edge_glow_shader() -> Option<Shader> {
    static SHADER: OnceLock<Option<Shader>> = OnceLock::new();
    SHADER.get_or_init(|| Shader::compile(EDGE_GLOW_WGSL).ok()).clone()
}

/// Corner radius (in points) of a standard macOS window frame on this OS release.
///
/// macOS 26 (Tahoe) increased standard window corners from 10pt to ~16pt continuous;
/// 15.5pt matches the continuous curve within ~0.3pt all around the corner so the
/// perimeter rim hugs the rounded edge without a dark gap or corner bulge.
fn macos_window_corner_radius() -> f32 {
    #[cfg(target_os = "macos")]
    {
        static RADIUS: OnceLock<f32> = OnceLock::new();
        *RADIUS.get_or_init(|| {
            let major = objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersion().majorVersion;
            if major >= 26 { 15.5 } else { 10.0 }
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        15.5
    }
}

/// Effective window corner radius (in points) so the border glow follows the window's
/// rounded corners rather than getting clipped off by them.
fn window_corner_radius(platform: Os, mode: Option<WindowMode>) -> f32 {
    if mode == Some(WindowMode::FullScreen) {
        return 0.0;
    }
    match platform {
        Os::MacOs => macos_window_corner_radius(),
        Os::Windows => {
            if mode == Some(WindowMode::Maximized) {
                0.0
            } else {
                8.0
            }
        }
        _ => 0.0,
    }
}

/// Full-window click-through perimeter glow plus a compact status pill when an agent or remote
/// device is driving the computer's screen or an `agent-browser` instance.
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
            let kind = move || current.with(|g| g.as_ref().map_or(GlowKind::Browser, |g| g.kind));
            let win = is_desktop().then(current_window);
            let corner_radius = move || {
                let mode = win.as_ref().and_then(|w| w.state()).map(|s| s.mode);
                window_corner_radius(os(), mode)
            };
            let rim = if !reduce_motion()
                && shaders_available()
                && let Some(program) = edge_glow_shader()
            {
                view()
                    .absolute()
                    .inset_0()
                    .pointer_events(PointerEvents::None)
                    .accessibility_elements_hidden(true)
                    .child(
                        shader()
                            .absolute()
                            .inset_0()
                            .source(program)
                            .uniform("color", move || color(tokens::ink(kind().ink())))
                            .uniform("radius", corner_radius)
                            .pointer_events(PointerEvents::None)
                            .accessibility_elements_hidden(true),
                    )
            } else {
                view()
                    .absolute()
                    .inset_0()
                    .rounded(move || px(corner_radius()))
                    .border_2()
                    .border_color(move || tokens::ink(kind().ink()))
                    .opacity(0.75)
                    .pointer_events(PointerEvents::None)
                    .accessibility_elements_hidden(true)
            };

            let pill = move || {
                let pill_content = view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .px_2p5()
                    .py_1()
                    .rounded_full()
                    .bg(|| theme().popover)
                    .border_1()
                    .border_color(move || tokens::ink(kind().ink()))
                    .shadow_md()
                    .child(when(move || kind() == GlowKind::Computer, || tidal_drop(Ink::Attention)))
                    .child(when(move || kind() == GlowKind::Browser, || tidal_drop(Ink::Live)))
                    .child(icon_of(move || kind().glyph(), 12.0).text_color(move || tokens::ink(kind().text_ink())))
                    .child(
                        label(
                            move || current.with(|g| g.as_ref().map_or_else(SharedString::default, |g| g.text.clone())),
                            Type::Meta,
                        )
                        .text_color(move || tokens::ink(kind().text_ink()))
                        .number_of_lines(1),
                    );

                let clickable = current.with(|g| g.as_ref().and_then(|g| g.target.clone())).is_some();
                if clickable {
                    pill_content
                        .cursor_pointer()
                        .hover(|s| s.bg(|| theme().accent))
                        .active(|s| s.scale(motion::press_scale(false)))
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
                } else {
                    pill_content
                }
            };

            let top_inset = if is_desktop() { BAR + 6.0 } else { 8.0 };
            view()
                .bind_motion(&frame_motion)
                .absolute()
                .inset_0()
                .pointer_events(PointerEvents::BoxNone)
                .child(rim)
                .child(
                    view()
                        .absolute()
                        .top(px(top_inset))
                        .left_0()
                        .right_0()
                        .pt_safe_area()
                        .items_center()
                        .pointer_events(PointerEvents::BoxNone)
                        .child(pill()),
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
        browsers: &[&str],
    ) -> HostGlowInput {
        HostGlowInput {
            home: PathBuf::from(format!("/tmp/{name}")),
            computer_name: name.to_owned().into(),
            elsewhere,
            activity: HostActivity {
                computer,
                computer_session: computer_session.map(|id| SessionId(id.to_owned())),
                browser_sessions: browsers.iter().map(|id| SessionId((*id).to_owned())).collect(),
            },
        }
    }

    #[test]
    fn computer_takes_priority_over_browser_and_local_over_remote() {
        let hosts = vec![host("Studio", true, true, Some("w9"), &[]), host("MacBook", false, false, None, &["w2"])];
        let glow = resolve_glow(&hosts, true).unwrap();
        assert_eq!(glow.kind, GlowKind::Computer);
        assert_eq!(glow.text, "Using screen \u{b7} w9 on Studio");

        let both_computer =
            vec![host("Studio", true, true, Some("w9"), &[]), host("MacBook", false, true, Some("w1"), &[])];
        let glow = resolve_glow(&both_computer, true).unwrap();
        assert_eq!(glow.kind, GlowKind::Computer);
        assert_eq!(glow.text, "Using screen \u{b7} w1");
    }

    #[test]
    fn browser_activity_formats_single_and_multiple_sessions() {
        let single = vec![host("MacBook", false, false, None, &["w4"])];
        let glow = resolve_glow(&single, false).unwrap();
        assert_eq!(glow.kind, GlowKind::Browser);
        assert_eq!(glow.text, "Using browser \u{b7} w4");

        let multi = vec![host("MacBook", false, false, None, &["w4", "w7"])];
        let glow = resolve_glow(&multi, false).unwrap();
        assert_eq!(glow.kind, GlowKind::Browser);
        assert_eq!(glow.text, "Using browser \u{b7} 2 sessions");
    }

    #[test]
    fn edge_glow_shader_compiles_with_corner_radius_uniform() {
        let compiled = Shader::compile(EDGE_GLOW_WGSL);
        assert!(compiled.is_ok(), "EDGE_GLOW_WGSL failed to compile: {compiled:?}");
    }

    #[test]
    fn window_corner_radius_matches_platform_and_window_mode() {
        assert!(window_corner_radius(Os::MacOs, Some(WindowMode::Normal)) > 0.0);
        assert!(window_corner_radius(Os::MacOs, Some(WindowMode::Maximized)) > 0.0);
        assert_eq!(window_corner_radius(Os::MacOs, Some(WindowMode::FullScreen)), 0.0);

        assert_eq!(window_corner_radius(Os::Windows, Some(WindowMode::Normal)), 8.0);
        assert_eq!(window_corner_radius(Os::Windows, Some(WindowMode::Maximized)), 0.0);
        assert_eq!(window_corner_radius(Os::Windows, Some(WindowMode::FullScreen)), 0.0);

        assert_eq!(window_corner_radius(Os::Linux, Some(WindowMode::Normal)), 0.0);
        assert_eq!(window_corner_radius(Os::Ios, None), 0.0);
    }
}
