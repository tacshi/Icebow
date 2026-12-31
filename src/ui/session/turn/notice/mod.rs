pub(in crate::ui::session::turn) mod background;
pub(in crate::ui::session::turn) mod board;

use crate::i18n::tr_args_string;
use crate::ui::room;
use std::{rc::Rc, sync::OnceLock};

use icebow_proto::{Quote, SessionId, SessionState};
use nsh_base::{text_view, text_view::MarkdownOptions, theme};
use nsh_core::{prelude::*, shader::Shader};

use super::{
    prose::{numbered_code_blocks, quotable},
    words,
};
use crate::{
    i18n::{said, tr, tr_args, tr_string},
    keybindings::{ActionId, CardHandlers, CardPriority, current_keybindings},
    timeline::{RoleCard, SpawnedCard},
    ui::{
        button::{NavFocusable, Size, action_badge, bindable, focus_ring, sized_button},
        icons::{Icon, icon, icon_of},
        line::Fill,
        motion,
        settings::choices::touch_hit_slop,
        text::{STRONG, Type, label, mono},
        tokens::{self, Ink},
    },
};

/// Severity/tone of an automated Icebow wake notice, mapped directly to semantic theme tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    /// Completed cleanly (`Ink::Success`).
    Success,
    /// Merge conflicts or items needing attention (`Ink::Attention`).
    Attention,
    /// CI failures (`theme().destructive`).
    Destructive,
    /// Review comments or general automated wakes (`Ink::Live`).
    Live,
    /// Optimistic `@provider` consult in flight before the host acknowledges it (Direction C: Paper Sheen).
    Sending,
    /// Something resting that asks nothing of the person, as a role sidecar that is done.
    Quiet,
}

/// Semantic action shown on the trailing button of an [`AutomatedNotice`] card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CardAction {
    /// Opens the sidecar or child session in the Right Stage.
    Open,
    /// Currently open beside the conversation in the Right Stage.
    Viewing,
}

impl CardAction {
    pub(super) fn label(self) -> SharedString {
        match self {
            CardAction::Open => tr("common.open"),
            CardAction::Viewing => tr("sessions.turn.notice.viewing"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AutomatedNotice {
    /// Short source name, e.g. `"PR Watch"`.
    pub source: SharedString,
    /// Optional subject reference, e.g. `"PR #139"`.
    pub subject: Option<SharedString>,
    /// Optional concise event badge, e.g. `"Merge conflict"`, `"CI failed"`, `"2 comments"`.
    pub badge: Option<SharedString>,
    /// Human-readable one-line summary of why Icebow woke the session.
    pub summary: SharedString,
    /// Full prompt sent to the agent (without the raw `(Icebow ...)` prefix).
    pub prompt: SharedString,
    pub tone: Tone,
    /// What leads the header, and the word at its end: PR Watch's eye and "Auto-woke".
    pub icon: Icon,
    pub tag: SharedString,
    /// Action button shown in the header when pressing it runs or opens what the card is about.
    pub action: Option<CardAction>,
    /// Whether `source` is a handle or session identifier rendered in monospace.
    pub mono_source: bool,
}

impl AutomatedNotice {
    /// A notice of `tone` with PR Watch's look and nothing said yet.
    pub(super) fn new(tone: Tone) -> Self {
        Self {
            source: SharedString::default(),
            subject: None,
            badge: None,
            summary: SharedString::default(),
            prompt: SharedString::default(),
            tone,
            icon: Icon::Eye,
            tag: tr("sessions.turn.notice.auto_woke"),
            action: None,
            mono_source: false,
        }
    }
}

/// What a role card shows of its sidecar session, as the session screen knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleCardStatus {
    pub state: SessionState,
    pub says: SharedString,
    pub viewing: bool,
    pub read_only: bool,
    pub blocked: bool,
}

type RoleStatusFn = Rc<dyn Fn(&SessionId, Option<&icebow_proto::HostId>) -> Option<RoleCardStatus>>;
type RoleOpenFn = Rc<dyn Fn(&SessionId, Option<&icebow_proto::HostId>)>;
type RoleSetAccessFn = Rc<dyn Fn(&SessionId, Option<&icebow_proto::HostId>, icebow_proto::SidecarAccess, bool)>;
type RoleReachableFn = Rc<dyn Fn(&icebow_proto::HostId) -> bool>;
type HasMainFn = Rc<dyn Fn() -> bool>;
type SendToMainFn = Rc<dyn Fn(&str)>;

/// How sidecar cards in a timeline learn of their sidecars and open them beside the chat.
#[derive(Clone)]
pub struct RoleCards {
    pub status: RoleStatusFn,
    pub open: RoleOpenFn,
    /// Updates a sidecar's permission level in place, optionally retrying blocked actions.
    pub set_access: RoleSetAccessFn,
    /// Whether the paired computer hosting a cross-host sidecar is connected right now.
    pub reachable: RoleReachableFn,
    /// Whether the timeline currently belongs to a `@provider` sidecar whose replies can be
    /// handed back to the parent main session's composer. Evaluated reactively.
    pub has_main: HasMainFn,
    /// Hands a sidecar reply's words back to the parent main session's composer as a quoted draft.
    pub send_to_main: SendToMainFn,
}

type StartedStatusFn = Rc<dyn Fn(&SpawnedCard) -> Option<RoleCardStatus>>;
type StartedOpenFn = Rc<dyn Fn(&SpawnedCard)>;

/// How the cards of sessions an agent started learn of them, and open them in Main, where the Stage
/// shows their changes and files.
#[derive(Clone)]
pub(crate) struct StartedCards {
    /// How the session stands, unless it is on a computer out of reach.
    pub status: StartedStatusFn,
    pub open: StartedOpenFn,
}

/// A `@provider` sidecar's card in the main timeline, in PR Watch's grammar: `@codex`, its
/// state as the badge, "Read-only" as the tag, what it says now, and what it was asked as the
/// prompt. `reachable` is false only when the computer hosting a cross-host sidecar is offline;
/// a connected computer that hasn't listed the sidecar yet is not offline. When `card.sending`
/// is true, the card renders in its in-flight Paper Sheen state until the host acknowledges it.
pub(super) fn role_notice(
    card: &RoleCard,
    status: Option<&RoleCardStatus>,
    reachable: bool,
    slow_sending: bool,
) -> AutomatedNotice {
    let computer = card.computer.as_deref().map(str::trim).filter(|c| !c.is_empty());
    let subject =
        (!card.agent.is_empty() && !card.agent.eq_ignore_ascii_case(&card.handle)).then(|| card.agent.clone());
    let icon = if card.agent.is_empty() { Icon::At } else { Icon::of_agent(&card.agent) };
    if card.sending {
        let ro = tr_string("sessions.turn.notice.read_only");
        let tag = match (card.read_only, computer) {
            (true, Some(comp)) => SharedString::from(format!("{ro} \u{00b7} {comp}")),
            (true, None) => SharedString::from(ro),
            (false, Some(comp)) => SharedString::from(comp.to_owned()),
            (false, None) => SharedString::from(""),
        };
        let summary = match (computer, slow_sending) {
            (Some(comp), false) => tr_args("sessions.turn.notice.packing_context", &[("computer", &comp)]),
            (Some(comp), true) => tr_args("sessions.turn.notice.still_reaching", &[("computer", &comp)]),
            (None, false) => tr("sessions.turn.notice.sending_ellipsis"),
            (None, true) => tr("sessions.turn.notice.still_sending"),
        };
        return AutomatedNotice {
            source: SharedString::from(format!("@{}", card.handle)),
            subject,
            badge: Some(tr("sessions.turn.notice.sending")),
            summary,
            prompt: card.asked.clone(),
            icon,
            tag,
            action: None,
            mono_source: true,
            ..AutomatedNotice::new(Tone::Sending)
        };
    }
    let remote_offline = card.host.is_some() && !reachable;
    let (badge, tone) = if remote_offline {
        (Some(tr("common.offline")), Tone::Quiet)
    } else {
        match status.map(|status| status.state) {
            Some(SessionState::Running) => (Some(tr("sessions.turn.work.working")), Tone::Live),
            Some(SessionState::Waiting) => (Some(tr("sessions.turn.notice.needs_you")), Tone::Attention),
            Some(SessionState::Stopped) => (Some(tr("tray.status.stopped")), Tone::Destructive),
            _ => (None, Tone::Quiet),
        }
    };
    let says = if remote_offline {
        Some(match computer {
            Some(comp) => tr_args("sessions.turn.notice.computer_offline_named", &[("computer", &comp)]),
            None => tr("sessions.turn.notice.computer_offline"),
        })
    } else {
        status.map(|status| status.says.clone()).filter(|says| !says.trim().is_empty())
    };
    let read_only = status.is_none_or(|status| status.read_only);
    let ro = tr_string("sessions.turn.notice.read_only");
    let tag = match (read_only, computer) {
        (true, Some(comp)) => SharedString::from(format!("{ro} \u{00b7} {comp}")),
        (true, None) => SharedString::from(ro),
        (false, Some(comp)) => SharedString::from(comp.to_owned()),
        (false, None) => SharedString::from(""),
    };
    let action = (!remote_offline).then_some(if status.is_some_and(|status| status.viewing) {
        CardAction::Viewing
    } else {
        CardAction::Open
    });
    AutomatedNotice {
        source: SharedString::from(format!("@{}", card.handle)),
        subject,
        badge,
        summary: says.unwrap_or_else(|| fallback_summary(&card.asked).into()),
        prompt: card.asked.clone(),
        icon,
        tag,
        action,
        mono_source: true,
        ..AutomatedNotice::new(tone)
    }
}

/// A child session started via `start_session`, shown inline in the parent timeline with live
/// provider/model metadata, status badge, optional swap attribution, and one-tap Open.
pub(super) fn spawned_notice(card: &SpawnedCard, status: Option<&RoleCardStatus>) -> AutomatedNotice {
    let (badge, tone) = match status.map(|status| status.state) {
        Some(SessionState::Running) => (Some(tr("sessions.turn.work.working")), Tone::Live),
        Some(SessionState::Waiting) => (Some(tr("sessions.turn.notice.needs_you")), Tone::Attention),
        Some(SessionState::Stopped) => (Some(tr("tray.status.stopped")), Tone::Destructive),
        Some(SessionState::Done) => (Some(tr("common.done")), Tone::Quiet),
        None => (None, Tone::Quiet),
    };
    let source = if card.here || card.computer.is_empty() {
        SharedString::from(card.child.0.clone())
    } else {
        SharedString::from(format!("{} \u{00b7} {}", card.child.0, card.computer))
    };
    let mut spec = Vec::new();
    if !card.agent.is_empty() {
        spec.push(card.agent.as_ref());
    }
    if !card.model.is_empty() {
        spec.push(card.model.as_ref());
    }
    if !card.effort.is_empty() {
        spec.push(card.effort.as_ref());
    }
    let subject = (!spec.is_empty()).then(|| SharedString::from(spec.join(" \u{00b7} ")));
    let tag = if !card.swapped_from.is_empty() {
        tr_args("sessions.asks.errand.swapped_from", &[("orig", &card.swapped_from)])
    } else {
        SharedString::default()
    };
    let says = status.map(|status| status.says.clone()).filter(|says| !says.trim().is_empty());
    let action = (card.here || status.is_some()).then_some(if status.is_some_and(|status| status.viewing) {
        CardAction::Viewing
    } else {
        CardAction::Open
    });
    let icon = if card.agent.is_empty() { Icon::Agent } else { Icon::of_agent(&card.agent) };
    AutomatedNotice {
        source,
        subject,
        badge,
        summary: says.unwrap_or_else(|| fallback_summary(&card.asked).into()),
        prompt: card.asked.clone(),
        icon,
        tag,
        action,
        mono_source: true,
        ..AutomatedNotice::new(tone)
    }
}

/// Parses an automated Icebow wake prompt such as `(Icebow PR Watch)\n...` into a structured
/// [`AutomatedNotice`]. Returns `None` for ordinary user messages so they keep the standard bubble.
pub(super) fn parse_automated(text: &str) -> Option<AutomatedNotice> {
    let trimmed = text.trim_start();
    let (first_line, rest) = trimmed.split_once('\n')?;
    let header = first_line.trim();
    let inner = header.strip_prefix('(')?.strip_suffix(')')?;
    let source_raw = inner.strip_prefix("Icebow ")?.trim();
    if source_raw.is_empty() {
        return None;
    }
    let body = rest.trim();
    if body.is_empty() {
        return None;
    }

    if source_raw.eq_ignore_ascii_case("PR Watch") {
        Some(parse_pr_watch(body))
    } else {
        Some(AutomatedNotice {
            source: said(source_raw),
            summary: said(&fallback_summary(body)),
            prompt: SharedString::from(body.to_owned()),
            ..AutomatedNotice::new(Tone::Live)
        })
    }
}

fn parse_pr_watch(body: &str) -> AutomatedNotice {
    let mut pr: Option<String> = None;
    let mut has_ci = false;
    let mut has_conflict = false;
    let mut conflict_base: Option<String> = None;
    let mut ci_checks: Option<String> = None;
    let mut comment_count: Option<u32> = None;

    for part in body.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
        if let Some(after) = part.strip_prefix("CI failed on PR #") {
            has_ci = true;
            if pr.is_none() {
                pr = take_digits(after);
            }
            if let Some(open) = after.find('(')
                && let Some(close) = after[open + 1..].find(')')
            {
                let checks = after[open + 1..open + 1 + close].trim();
                if !checks.is_empty() {
                    ci_checks = Some(checks.to_owned());
                }
            }
        } else if let Some(after) = part.strip_prefix("PR #")
            && part.contains("merge conflicts")
        {
            has_conflict = true;
            if pr.is_none() {
                pr = take_digits(after);
            }
            if let Some(with_idx) = part.find("with ") {
                let after_with = &part[with_idx + 5..];
                let base = after_with.split(['.', '\n']).next().unwrap_or("").trim().trim_matches('`');
                if !base.is_empty() {
                    conflict_base = Some(base.to_owned());
                }
            }
        } else if let Some(idx) = part.find(" new review comment(s) on PR #") {
            let count = part[..idx].trim().parse::<u32>().ok().unwrap_or(1);
            comment_count = Some(comment_count.unwrap_or(0).saturating_add(count));
            if pr.is_none() {
                pr = take_digits(&part[idx + " new review comment(s) on PR #".len()..]);
            }
        }
    }

    let subject = pr.as_ref().map(|num| SharedString::from(format!("PR #{num}")));
    let pr_label = pr.as_ref().map_or_else(|| tr_string("app.turn_notice.this_pr"), |num| format!("PR #{num}"));

    let event_count = usize::from(has_ci) + usize::from(has_conflict) + usize::from(comment_count.is_some());

    let (tone, badge, summary) = if event_count == 0 {
        (Tone::Live, None, fallback_summary(body))
    } else if event_count > 1 {
        let mut labels = Vec::new();
        if has_ci {
            labels.push(tr_string("app.turn_notice.ci_failed"));
        }
        if has_conflict {
            labels.push(tr_string("app.turn_notice.merge_conflicts"));
        }
        if let Some(n) = comment_count {
            labels.push(if n == 1 {
                tr_string("app.turn_notice.1_review_comment")
            } else {
                tr_args_string("app.turn_notice.n_review_comments", &[("n", &n)])
            });
        }
        let tone = if has_ci {
            Tone::Destructive
        } else if has_conflict {
            Tone::Attention
        } else {
            Tone::Live
        };
        let badge = if has_ci { tr("app.turn_notice.ci_failed") } else { tr("app.turn_notice.merge_conflict") };
        (tone, Some(badge), format!("{pr_label}: {}", labels.join(" · ")))
    } else if has_ci {
        let summary = match ci_checks {
            Some(checks) => tr_args_string(
                "app.turn_notice.ci_failed_on_pr_label_checks",
                &[("pr_label", &pr_label), ("checks", &checks)],
            ),
            None => tr_args_string("app.turn_notice.ci_failed_on_pr_label", &[("pr_label", &pr_label)]),
        };
        (Tone::Destructive, Some(tr("app.turn_notice.ci_failed")), summary)
    } else if has_conflict {
        let summary = match conflict_base {
            Some(base) => tr_args_string(
                "app.turn_notice.pr_label_has_merge_conflicts_with_base",
                &[("pr_label", &pr_label), ("base", &base)],
            ),
            None => tr_args_string("app.turn_notice.pr_label_has_merge_conflicts", &[("pr_label", &pr_label)]),
        };
        (Tone::Attention, Some(tr("app.turn_notice.merge_conflict")), summary)
    } else {
        let n = comment_count.unwrap_or(1);
        let badge = if n == 1 {
            tr_string("app.turn_notice.1_comment")
        } else {
            tr_args_string("app.turn_notice.n_comments", &[("n", &n)])
        };
        let summary = if n == 1 {
            tr_args_string("app.turn_notice.1_new_review_comment_on_pr_label", &[("pr_label", &pr_label)])
        } else {
            tr_args_string("app.turn_notice.n_new_review_comments_on_pr_label", &[("n", &n), ("pr_label", &pr_label)])
        };
        (Tone::Live, Some(SharedString::from(badge)), summary)
    };

    AutomatedNotice {
        source: tr("app.turn_notice.pr_watch"),
        subject,
        badge,
        summary: SharedString::from(summary),
        prompt: SharedString::from(body.to_owned()),
        ..AutomatedNotice::new(tone)
    }
}

fn take_digits(s: &str) -> Option<String> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    (!digits.is_empty()).then_some(digits)
}

fn fallback_summary(body: &str) -> String {
    let first_line = body.lines().find(|line| !line.trim().is_empty()).unwrap_or(body).trim();
    let sentence = first_line.split_once(". ").map_or(first_line, |(head, _)| head);
    let unmarked = sentence.trim_start_matches(['#', '>', '-', '*', ' ']);
    unmarked.replace("**", "").replace('`', "")
}

/// Direction C ("Paper Sheen") GPU fill shader for in-flight sending cards: a calm,
/// aspect-normalized diagonal luster sweep over a subtly veiled paper surface, strictly driven
/// by semantic theme tokens and paused whenever settled or under reduced motion.
const PAPER_SHEEN_WGSL: &str = r#"
struct Uniforms {
    base_color: vec4f,
    sheen_tint: vec4f,
    sheen_peak: vec4f,
    intensity: f32,
}

fn shade(uv: vec2f) -> vec4f {
    let period = 2.15;
    let phase = fract(nsh.time / period);
    let eased = phase * phase * (3.0 - 2.0 * phase);
    let aspect = clamp(nsh.size.x / max(nsh.size.y, 1.0), 1.0, 12.0);
    let diag = uv.x - (uv.y - 0.5) * (0.34 / aspect);
    let center = mix(-0.35, 1.35, eased);
    let dist = abs(diag - center);
    let band = smoothstep(0.24, 0.0, dist);
    let peak = smoothstep(0.085, 0.0, dist);
    let tint_mix = band * uniforms.sheen_tint.a * uniforms.intensity;
    let peak_mix = peak * uniforms.sheen_peak.a * uniforms.intensity;
    var rgb = mix(uniforms.base_color.rgb, uniforms.sheen_tint.rgb, tint_mix);
    rgb = mix(rgb, uniforms.sheen_peak.rgb, peak_mix);
    return vec4f(rgb, uniforms.base_color.a);
}
"#;

fn paper_sheen_shader() -> Option<Shader> {
    static COMPILED: OnceLock<Option<Shader>> = OnceLock::new();
    COMPILED.get_or_init(|| Shader::compile(PAPER_SHEEN_WGSL).ok()).clone()
}

/// Slightly veiled card surface (78% card blended toward page background) used while an
/// optimistic sending card awaits host acknowledgement.
fn veiled_card_surface() -> AdaptiveColor {
    let t = theme();
    AdaptiveColor { light: t.card.light.mix(t.background.light, 0.22), dark: t.card.dark.mix(t.background.dark, 0.22) }
}

/// Subtle highlight crest for the Paper Sheen sweep: warm paper luster in light mode,
/// restrained cool mist in dark mode so foreground text contrast stays well above AA.
fn paper_sheen_peak() -> AdaptiveColor {
    let t = theme();
    AdaptiveColor { light: t.card.light.alpha(0.55), dark: t.foreground.dark.alpha(0.06) }
}

pub(super) fn accent_color(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Success => tokens::ink(Ink::Success),
        Tone::Attention => tokens::ink(Ink::Attention),
        Tone::Destructive => theme().destructive,
        Tone::Live | Tone::Sending => tokens::ink(Ink::Live),
        Tone::Quiet => theme().muted_foreground.opacity(0.45),
    }
}

pub(super) fn badge_bg(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Success => tokens::ink(Ink::SuccessWash),
        Tone::Attention => tokens::ink(Ink::AttentionWash),
        Tone::Destructive => tokens::ink(Ink::DangerWash),
        Tone::Live => tokens::ink(Ink::LiveWash),
        Tone::Sending | Tone::Quiet => theme().muted,
    }
}

pub(super) fn badge_fg(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Success => tokens::ink(Ink::Success),
        Tone::Attention => tokens::ink(Ink::AttentionText),
        Tone::Destructive => theme().destructive,
        Tone::Live => tokens::ink(Ink::Live),
        Tone::Sending | Tone::Quiet => theme().muted_foreground,
    }
}

fn card_border(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Success => tokens::ink(Ink::Success).opacity(0.32),
        Tone::Attention => tokens::ink(Ink::Attention).opacity(0.45),
        Tone::Destructive => theme().destructive.opacity(0.36),
        Tone::Live | Tone::Sending => tokens::ink(Ink::Live).opacity(0.30),
        Tone::Quiet => theme().border,
    }
}

fn header_bg(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Success => tokens::ink(Ink::SuccessWash).opacity(0.36),
        Tone::Attention => tokens::ink(Ink::AttentionWash).opacity(0.44),
        Tone::Destructive => tokens::ink(Ink::DangerWash).opacity(0.36),
        Tone::Live | Tone::Sending => tokens::ink(Ink::LiveWash).opacity(0.34),
        Tone::Quiet => theme().muted.opacity(0.34),
    }
}

fn emblem_bg(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Success => tokens::ink(Ink::SuccessWash),
        Tone::Attention => tokens::ink(Ink::AttentionWash),
        Tone::Destructive => tokens::ink(Ink::DangerWash),
        Tone::Live | Tone::Sending => tokens::ink(Ink::LiveWash),
        Tone::Quiet => theme().muted,
    }
}

fn emblem_fg(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Success => tokens::ink(Ink::Success),
        Tone::Attention => tokens::ink(Ink::AttentionText),
        Tone::Destructive => theme().destructive,
        Tone::Live | Tone::Sending => tokens::ink(Ink::Live),
        Tone::Quiet => theme().muted_foreground,
    }
}

/// Three staggered micro-dots shown inside the `Sending` status pill while in transit.
fn sending_dots() -> impl IntoElement {
    let dot = |delay_ms: f32| {
        let pulse = motion().entering(motion::sending_dot(delay_ms));
        view().bind_motion(&pulse).size(px(3.5)).rounded_full().bg(crate::ui::paint::LIVE)
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(2.5))
        .mr(px(1.5))
        .accessibility_elements_hidden(true)
        .child(dot(0.0))
        .child(dot(160.0))
        .child(dot(320.0))
}

/// Header action button for role, offer, and spawned-session cards.
///
/// Built on [`Size::Xs`] geometry so touch targets reach 44pt/48dp via hit-slop without stretching
/// the header row into a tall block, with distinct visual and accessibility states for
/// [`CardAction::Open`], [`CardAction::Viewing`], and [`CardAction::Run`].
fn card_action_button(
    action: impl Fn() -> CardAction + Copy + 'static,
    source: impl Fn() -> SharedString + Copy + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    open_it: Rc<dyn Fn()>,
) -> AnyElement {
    let scale = motion::press_scale(false);
    let viewing = move || action() == CardAction::Viewing;
    let lead = when(move || action() == CardAction::Viewing, || icon(Icon::SideBySide, 12.0));
    let trail = when(
        move || action() == CardAction::Open,
        || view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronRight, 12.0)),
    );
    let btn =
        sized_button(Size::Xs)
            .border_1()
            .style_when(move || action() == CardAction::Open, |s| s.pr_2())
            .style_when(move || action() != CardAction::Open, |s| s.gap_1p5())
            .bg(move || match action() {
                CardAction::Open => theme().card,
                CardAction::Viewing => tokens::ink(Ink::LiveWash),
            })
            .border_color(move || match action() {
                CardAction::Open => theme().border,
                CardAction::Viewing => tokens::ink(Ink::Live).opacity(0.20),
            })
            .text_color(move || match action() {
                CardAction::Open => theme().foreground,
                CardAction::Viewing => tokens::ink(Ink::Live),
            })
            .hover(move |s| {
                s.bg(move || match action() {
                    CardAction::Open => theme().muted,
                    CardAction::Viewing => tokens::ink(Ink::Live).opacity(0.18),
                })
                .border_color(move || match action() {
                    CardAction::Open => theme().border,
                    CardAction::Viewing => tokens::ink(Ink::Live).opacity(0.28),
                })
            })
            .active(move |s| {
                s.bg(move || match action() {
                    CardAction::Open => theme().border,
                    CardAction::Viewing => tokens::ink(Ink::Live).opacity(0.26),
                })
                .scale(scale)
            })
            .selected(viewing)
            .test_id(&format!("open-{}", untracked(source).trim_start_matches('@')))
            .accessibility_label(move || Some(SharedString::from(format!("{} {}", action().label(), source()))))
            .on_press({
                let open_it = Rc::clone(&open_it);
                move || open_it()
            })
            .nav_focus_in_scope(10, 20, false, move || {
                open_it();
                true
            })
            .child(lead)
            .child(label(move || action().label(), Type::Meta).number_of_lines(1).style_with(move |s| {
                s.font_weight(if action() == CardAction::Open { FontWeight::MEDIUM } else { STRONG })
            }))
            .child(trail)
            .child(action_badge(ActionId::CardPrimary, false, active));
    bindable(ActionId::CardPrimary, btn)
}

/// Label shown beside the leading header icon: avoids repeating `@` when `icon` is already
/// [`Icon::At`].
fn header_source(icon: Icon, source: SharedString) -> SharedString {
    if icon == Icon::At
        && let Some(handle) = source.strip_prefix('@')
        && !handle.is_empty()
    {
        return SharedString::from(handle.to_owned());
    }
    source
}

pub(super) fn automated_card(
    notice: impl Fn() -> AutomatedNotice + Copy + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    acts: View,
    shown: Signal<bool>,
    open_it: Option<Rc<dyn Fn()>>,
) -> impl IntoElement {
    automated_card_with(notice, on_ask, acts, shown, open_it, None)
}

/// Option A + D: Left-aligned System Event Card for automated Icebow wakes, with a semantic accent
/// stripe, structured header + summary, optional interactive header control, and a collapsible
/// prompt toggle.
pub(super) fn automated_card_with(
    notice: impl Fn() -> AutomatedNotice + Copy + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    acts: View,
    shown: Signal<bool>,
    open_it: Option<Rc<dyn Fn()>>,
    header_control: Option<AnyElement>,
) -> impl IntoElement {
    let open = signal(false);
    let active_sig = signal(false);
    let active = move || active_sig.get();
    let has_action = move || notice().action.is_some();
    if let Some(kb) = current_keybindings() {
        let primary = open_it.clone().map(|open_it| {
            Rc::new(move || {
                if untracked(has_action) {
                    open_it();
                    true
                } else {
                    false
                }
            }) as Rc<dyn Fn() -> bool>
        });
        let inspect = Rc::new(move || {
            open.update(|v| *v = !*v);
            true
        });
        let card_id = kb.register_card(
            CardPriority::Notice,
            CardHandlers { primary, inspect: Some(inspect), ..CardHandlers::default() },
        );
        effect(move || active_sig.set(kb.is_active_card(card_id)));
    }
    let tone = move || notice().tone;
    let sending = move || tone() == Tone::Sending;
    let born_sending = untracked(sending);
    let source = move || notice().source;
    let shown_source = move || header_source(notice().icon, source());
    let subject = move || notice().subject;
    let badge = move || notice().badge;
    let summary = move || notice().summary;
    let prompt = move || notice().prompt;
    let tag = move || notice().tag;
    let action = move || notice().action.unwrap_or(CardAction::Open);

    let badge_view = when(
        move || badge().is_some(),
        move || {
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .px_2()
                .py_0p5()
                .rounded_full()
                .bg(move || badge_bg(tone()))
                .role(AccessibilityRole::Status)
                .child(when(sending, sending_dots))
                .child(when(
                    move || !sending(),
                    move || view().size(px(5.0)).rounded_full().bg(move || accent_color(tone())),
                ))
                .child(
                    label(move || badge().unwrap_or_default(), Type::Micro)
                        .font_weight(STRONG)
                        .number_of_lines(1)
                        .text_color(move || badge_fg(tone())),
                )
        },
    );

    let header_w = signal(0.0_f32);
    let subject_min_w: f32 = if header_control.is_some() {
        420.0
    } else if open_it.is_some() {
        360.0
    } else {
        300.0
    };
    let show_subject = move || {
        if subject().is_none() {
            return false;
        }
        let scale = font_scale().max(1.0);
        let w = header_w.get();
        if w > 0.0 { w / scale >= subject_min_w } else { !room::compact() && scale <= 1.15 }
    };
    let header_min_h = move || {
        let base = Size::Xs.height();
        let text_h = (Type::Meta.size() * 1.45 * font_scale().max(1.0)).ceil() + 4.0;
        base.max(text_h)
    };
    let use_mono = untracked(|| notice().mono_source || source().starts_with('@'));
    let source_label = if use_mono { mono(shown_source, Type::Meta) } else { label(shown_source, Type::Meta) }
        .font_weight(STRONG)
        .number_of_lines(1)
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .text_color(crate::ui::paint::FOREGROUND);

    let emblem_glyph = move || {
        view()
            .size(px(22.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(move || emblem_bg(tone()))
            .text_color(move || emblem_fg(tone()))
            .accessibility_elements_hidden(true)
            .child(icon_of(move || notice().icon, 13.0))
    };
    let emblem = dynamic(move || {
        let badge = emblem_glyph();
        if sending() {
            let breath = motion().entering(motion::sending_rail_breath());
            badge.bind_motion(&breath).into_element()
        } else {
            badge.into_element()
        }
    });

    let header_row = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .style_with(move |s| s.min_h(px(header_min_h())))
        .on_layout(move |bounds: &Bounds<Points>| {
            let w = bounds.size.width.0;
            if (header_w.get_untracked() - w).abs() > 0.5 {
                header_w.set(w);
            }
        })
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .flex_1()
                .child(emblem)
                .child(source_label)
                .child(when(show_subject, move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .flex_shrink(room::GIVES_WAY)
                        .min_w(px(0.0))
                        .max_w(relative(1.0))
                        .child(
                            label(|| SharedString::from("\u{00b7}"), Type::Meta)
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(
                            label(move || subject().unwrap_or_default(), Type::Meta)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .tabular_nums()
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                }))
                .child(badge_view),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .max_w(relative(1.0))
                .flex_shrink_0()
                .child(header_control)
                .child(when(
                    move || !tag().is_empty(),
                    move || {
                        label(tag, Type::Micro)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(crate::ui::paint::MUTED_FG)
                    },
                ))
                .child(open_it.map(|open_it| {
                    when(has_action, move || {
                        let btn = card_action_button(action, source, active, Rc::clone(&open_it));
                        if born_sending {
                            let arrives = motion().entering(motion::card_action_arrives());
                            view().bind_motion(&arrives).child(btn).into_element()
                        } else {
                            btn
                        }
                    })
                })),
        );

    let header = view()
        .px_3()
        .py_1p5()
        .border_b(px(0.5))
        .border_color(|| theme().border.opacity(0.68))
        .bg(move || header_bg(tone()))
        .child(header_row);

    let toggle_h = if room::fingers() { 24.0 } else { 22.0 };
    let toggle = bindable(
        ActionId::CardInspect,
        nsh_base::button()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .h(px(toggle_h))
            .hit_slop(touch_hit_slop(toggle_h))
            .px_1p5()
            .rounded(px(6.0))
            .text_color(crate::ui::paint::MUTED_FG)
            .transition_all()
            .duration(motion::INSTANT)
            .style_when(move || open.get(), |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .focus_visible(focus_ring)
            .accessibility_label(move || {
                Some(if open.get() {
                    tr("sessions.turn.notice.hide_prompt_a11y")
                } else {
                    tr("sessions.turn.notice.show_prompt_a11y")
                })
            })
            .on_press(move || open.update(|v| *v = !*v))
            .nav_focus_in_scope(10, 25, false, move || {
                open.update(|v| *v = !*v);
                true
            })
            .child(icon_of(move || if open.get() { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0))
            .child(
                label(
                    move || {
                        if open.get() {
                            tr("sessions.turn.notice.hide_prompt")
                        } else {
                            tr("sessions.turn.notice.prompt")
                        }
                    },
                    Type::Micro,
                )
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1),
            )
            .child(action_badge(ActionId::CardInspect, false, active)),
    );

    let body_row = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2p5()
        .px_3()
        .py_2()
        .child(
            label(summary, Type::Step)
                .line_height(px(19.0))
                .style_with(|s| s.min_h(px((19.0 * font_scale().max(1.0)).ceil())))
                .number_of_lines(1_u32)
                .flex_1()
                .min_w(px(0.0))
                .text_color(move || if sending() { theme().muted_foreground } else { theme().foreground }),
        )
        .child(toggle);

    let expanded = when(
        move || open.get(),
        move || {
            view().px_3().pb_2p5().child(
                view()
                    .rounded(crate::ui::paint::CORNER_MD)
                    .bg(|| theme().muted.opacity(0.52))
                    .border_1()
                    .border_color(|| theme().border.opacity(0.72))
                    .px_3()
                    .py_2p5()
                    .child(quotable(
                        numbered_code_blocks(words::reading(
                            text_view(),
                            prompt,
                            MarkdownOptions { preserve_line_breaks: true, ..MarkdownOptions::default() },
                            Vec::new(),
                            Fill::Bubble,
                        ))
                        .gap_1p5()
                        .text_size(px(room::prose() - 1.0))
                        .line_height(px(room::prose_line() - 1.0))
                        .text_color(crate::ui::paint::FOREGROUND),
                        prompt,
                        on_ask,
                    )),
            )
        },
    );

    let pane_active = crate::keybindings::PaneActive::current();
    let sheen = when(
        move || sending() && shaders_available() && paper_sheen_shader().is_some(),
        move || {
            let compiled = paper_sheen_shader().expect("checked paper_sheen_shader is Some");
            shader()
                .source(compiled)
                .uniform("base_color", move || color(veiled_card_surface()))
                .uniform("sheen_tint", move || color(tokens::ink(Ink::Live).opacity(0.09)))
                .uniform("sheen_peak", move || color(paper_sheen_peak()))
                .uniform("intensity", move || if sending() && !motion::is_reduced() { 1.0_f32 } else { 0.0_f32 })
                .paused(move || {
                    !sending()
                        || motion::is_reduced()
                        || !pane_active.is_none_or(|gate| gate.get())
                        || lifecycle() == nsh_core::platform::Lifecycle::Background
                })
                .render_scale(0.5)
                .absolute()
                .inset_0()
                .pointer_events(PointerEvents::None)
                .accessibility_elements_hidden(true)
        },
    );

    let card = view()
        .relative()
        .w_full()
        .rounded(crate::ui::paint::CORNER_LG)
        .overflow_hidden()
        .bg(move || if sending() { veiled_card_surface() } else { theme().card })
        .border_1()
        .border_color(move || card_border(tone()))
        .shadow_sm()
        .child(sheen)
        .child(header)
        .child(body_row)
        .child(expanded);

    let card = if born_sending {
        let arrives = motion().entering(motion::role_card_arrives());
        card.bind_motion(&arrives)
    } else {
        card
    };

    view()
        .group()
        .w_full()
        .items_start()
        .gap_1()
        .pt_1()
        .on_long_press(move || shown.update(|shown| *shown = !*shown))
        .child(card)
        .child(acts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pr_watch_merge_conflict() {
        let raw = "(Icebow PR Watch)\nPR #139 now has merge conflicts with `main`. Merge `origin/main` (do not force-push), resolve the conflicts preserving intent without asking questions, run tests, and push.";
        let parsed = parse_automated(raw).expect("PR Watch conflict should parse");
        assert_eq!(parsed.source.as_ref(), "PR Watch");
        assert_eq!(parsed.subject.as_deref(), Some("PR #139"));
        assert_eq!(parsed.badge.as_deref(), Some("Merge conflict"));
        assert_eq!(parsed.summary.as_ref(), "PR #139 has merge conflicts with main");
        assert_eq!(parsed.tone, Tone::Attention);
        assert!(!parsed.prompt.starts_with("(Icebow PR Watch)"));
        assert!(parsed.prompt.starts_with("PR #139 now has merge conflicts"));
    }

    #[test]
    fn parses_pr_watch_ci_failure() {
        let raw = "(Icebow PR Watch)\nCI failed on PR #42 (build, test). Use `read_ci_logs` or check https://example.com, fix the cause, and push.";
        let parsed = parse_automated(raw).expect("PR Watch CI failure should parse");
        assert_eq!(parsed.subject.as_deref(), Some("PR #42"));
        assert_eq!(parsed.badge.as_deref(), Some("CI failed"));
        assert_eq!(parsed.summary.as_ref(), "CI failed on PR #42: build, test");
        assert_eq!(parsed.tone, Tone::Destructive);
    }

    #[test]
    fn parses_pr_watch_review_comments() {
        let raw = "(Icebow PR Watch)\n2 new review comment(s) on PR #88:\n- @alice (src/main.rs:10): Please rename this\n- @bob: Looks good otherwise\nAddress the feedback or explain why if a change is not appropriate.";
        let parsed = parse_automated(raw).expect("PR Watch review comments should parse");
        assert_eq!(parsed.subject.as_deref(), Some("PR #88"));
        assert_eq!(parsed.badge.as_deref(), Some("2 comments"));
        assert_eq!(parsed.summary.as_ref(), "2 new review comments on PR #88");
        assert_eq!(parsed.tone, Tone::Live);
    }

    #[test]
    fn parses_combined_pr_watch_events() {
        let raw = "(Icebow PR Watch)\nCI failed on PR #77 (lint). Use `read_ci_logs` or check https://example.com, fix the cause, and push.\n\nPR #77 now has merge conflicts with `main`. Merge `origin/main` (do not force-push), resolve the conflicts preserving intent without asking questions, run tests, and push.";
        let parsed = parse_automated(raw).expect("combined events should parse");
        assert_eq!(parsed.subject.as_deref(), Some("PR #77"));
        assert_eq!(parsed.badge.as_deref(), Some("CI failed"));
        assert_eq!(parsed.summary.as_ref(), "PR #77: CI failed · merge conflicts");
        assert_eq!(parsed.tone, Tone::Destructive);
    }

    #[test]
    fn a_role_card_reads_as_a_notice_of_its_sidecar() {
        let card = RoleCard {
            handle: "codex".into(),
            label: "Codex".into(),
            agent: "Codex".into(),
            child: SessionId("w9".into()),
            asked: "Review the changes".into(),
            host: None,
            computer: None,
            sending: false,
            read_only: true,
            sending_since_ms: None,
        };
        let status = |state, says: &str, viewing| RoleCardStatus {
            state,
            says: SharedString::from(says.to_owned()),
            viewing,
            read_only: true,
            blocked: false,
        };
        let working = role_notice(&card, Some(&status(SessionState::Running, "Reading store.rs", false)), true, false);
        assert_eq!(working.source.as_ref(), "@codex");
        assert_eq!(working.subject, None);
        assert_eq!(working.badge.as_deref(), Some("Working"));
        assert_eq!(working.tone, Tone::Live);
        assert_eq!(working.summary.as_ref(), "Reading store.rs");
        assert_eq!(working.tag.as_ref(), "Read-only");

        let remote_card = RoleCard {
            host: Some(icebow_proto::HostId("peer".into())),
            computer: Some("ROCKYPC".into()),
            ..card.clone()
        };
        let remote_notice =
            role_notice(&remote_card, Some(&status(SessionState::Running, "Reading diff", false)), true, false);
        assert_eq!(remote_notice.tag.as_ref(), "Read-only \u{00b7} ROCKYPC");
        assert_eq!(working.prompt.as_ref(), "Review the changes");
        assert_eq!((working.tag.as_ref(), working.icon), ("Read-only", Icon::of_agent("Codex")));
        assert_eq!(working.action, Some(CardAction::Open));

        let done = role_notice(&card, Some(&status(SessionState::Done, "", true)), true, false);
        assert_eq!((done.badge, done.tone), (None, Tone::Quiet));
        assert_eq!(done.summary.as_ref(), "Review the changes");
        assert_eq!(done.action, Some(CardAction::Viewing));

        let remote_card =
            RoleCard { host: Some(icebow_proto::HostId("peer-1".into())), computer: Some("ROCKYPC".into()), ..card };
        let offline = role_notice(&remote_card, None, false, false);
        assert_eq!(offline.badge.as_deref(), Some("Offline"));
        assert_eq!(offline.summary.as_ref(), "ROCKYPC is offline");
        assert_eq!(offline.tag.as_ref(), "Read-only \u{00b7} ROCKYPC");
        assert_eq!(offline.action, None);

        // Connected, but the peer hasn't listed the sidecar yet: not offline, still openable.
        let unlisted = role_notice(&remote_card, None, true, false);
        assert_eq!(unlisted.badge, None);
        assert_eq!(unlisted.summary.as_ref(), "Review the changes");
        assert_eq!(unlisted.action, Some(CardAction::Open));
    }

    #[test]
    fn a_sending_role_card_shows_transit_state_and_escalates_slow_wait() {
        let remote = RoleCard {
            handle: "claude".into(),
            label: "Claude Code".into(),
            agent: "Claude Code".into(),
            child: SessionId(String::new()),
            asked: "Review the protocol changes".into(),
            host: Some(icebow_proto::HostId("peer-1".into())),
            computer: Some("ROCKYPC".into()),
            sending: true,
            read_only: true,
            sending_since_ms: Some(1_000),
        };
        let in_flight = role_notice(&remote, None, true, false);
        assert_eq!(in_flight.source.as_ref(), "@claude");
        assert_eq!(in_flight.subject.as_deref(), Some("Claude Code"));
        assert_eq!(in_flight.badge.as_deref(), Some("Sending"));
        assert_eq!(in_flight.tone, Tone::Sending);
        assert_eq!(in_flight.tag.as_ref(), "Read-only \u{00b7} ROCKYPC");
        assert_eq!(in_flight.summary.as_ref(), "Packing context \u{00b7} ROCKYPC\u{2026}");
        assert_eq!(in_flight.prompt.as_ref(), "Review the protocol changes");
        assert_eq!(in_flight.action, None);

        let slow = role_notice(&remote, None, true, true);
        assert_eq!(slow.tone, Tone::Sending);
        assert_eq!(slow.summary.as_ref(), "Still reaching ROCKYPC\u{2026}");

        let local = RoleCard { host: None, computer: None, read_only: false, ..remote };
        let local_fast = role_notice(&local, None, true, false);
        assert_eq!(local_fast.tag.as_ref(), "");
        assert_eq!(local_fast.summary.as_ref(), "Sending\u{2026}");
        let local_slow = role_notice(&local, None, true, true);
        assert_eq!(local_slow.summary.as_ref(), "Still sending\u{2026}");
    }

    #[test]
    fn paper_sheen_shader_compiles_cleanly() {
        let compiled = Shader::compile(PAPER_SHEEN_WGSL);
        assert!(compiled.is_ok(), "Paper Sheen WGSL shader failed to compile: {:?}", compiled.err());
    }

    #[test]
    fn a_spawned_card_reads_as_a_notice_with_model_and_swap_attribution() {
        let card = SpawnedCard {
            child: SessionId("w145".into()),
            computer: "The Mac".into(),
            here: true,
            agent: "Claude Code".into(),
            model: "Sonnet 4.6".into(),
            effort: "Medium".into(),
            swapped_from: "Opus 4.6".into(),
            asked: "Audit errand race conditions".into(),
        };
        let status = RoleCardStatus {
            state: SessionState::Running,
            says: SharedString::from("Reading errand/mod.rs"),
            viewing: false,
            read_only: false,
            blocked: false,
        };
        let working = spawned_notice(&card, Some(&status));
        assert_eq!(working.source.as_ref(), "w145");
        assert_eq!(working.subject.as_deref(), Some("Claude Code · Sonnet 4.6 · Medium"));
        assert_eq!(working.badge.as_deref(), Some("Working"));
        assert_eq!(working.tone, Tone::Live);
        assert_eq!(working.tag.as_ref(), "Swapped from Opus 4.6");
        assert_eq!(working.summary.as_ref(), "Reading errand/mod.rs");
        assert_eq!(working.action, Some(CardAction::Open));
        assert_eq!(working.icon, Icon::Claude);

        let elsewhere = SpawnedCard { here: false, ..card };
        assert_eq!(spawned_notice(&elsewhere, Some(&status)).action, Some(CardAction::Open));
        assert_eq!(spawned_notice(&elsewhere, None).action, None, "its computer is out of reach");
    }

    #[test]
    fn ignores_normal_user_messages() {
        assert!(parse_automated("Fix the login bug").is_none());
        assert!(parse_automated("(note)\nPlease check this").is_none());
        assert!(parse_automated("(Icebow PR Watch)").is_none());
        assert!(parse_automated("(Icebow PR Watch)\n   ").is_none());
    }

    #[component]
    fn NoticeHarness() -> impl IntoElement {
        let body = || {
            let action = signal(CardAction::Open);
            let notice_card = move || AutomatedNotice {
                source: SharedString::from("@reviewer"),
                subject: Some(SharedString::from("Antigravity")),
                summary: SharedString::from("Done."),
                prompt: SharedString::from("Review the current changes."),
                icon: Icon::At,
                tag: SharedString::from("Read-only"),
                action: Some(action.get()),
                ..AutomatedNotice::new(Tone::Quiet)
            };
            let open_it: Rc<dyn Fn()> = Rc::new(move || {
                action.update(|current| {
                    *current = match *current {
                        CardAction::Open => CardAction::Viewing,
                        CardAction::Viewing => CardAction::Open,
                    };
                });
            });
            view().w(px(420.0)).child(automated_card(notice_card, |_| {}, view(), signal(false), Some(open_it)))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    #[test]
    fn card_action_button_stays_compact_with_full_mobile_hit_targets_and_selected_viewing_state() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::ui::button::mobile_hit_slop;

        for (os, width, expected_h, min_hit) in
            [(Os::MacOs, 900.0, 24.0, 24.0), (Os::Ios, 1024.0, 28.0, 44.0), (Os::Android, 400.0, 28.0, 48.0)]
        {
            let mut config = EngineConfig::new(Root::of::<NoticeHarness>());
            config.environment.os = os;
            config.viewport = nsh_core::Size::new(Points(width), Points(600.0));
            let mut app = Headless::start(config).unwrap();
            app.wait_for("id:open-reviewer").unwrap();
            assert_eq!(app.screen().count("text:/^reviewer$/").unwrap(), 1);
            assert_eq!(app.screen().count("text:/@reviewer/").unwrap(), 0);

            for (expected_label, expected_selected) in [("Open", false), ("Viewing", true)] {
                app.wait_for(expected_label).unwrap();
                let size = app.screen().layout("id:open-reviewer").unwrap().unwrap().bounds.size;
                assert!(
                    (size.height.0 - expected_h).abs() < 0.5,
                    "{os:?} {expected_label} visual height should be {expected_h}, got {}",
                    size.height.0
                );
                if os != Os::MacOs {
                    let slop = mobile_hit_slop(size.height.0, min_hit);
                    let hit_w = size.width.0 + slop.left.0 + slop.right.0;
                    let hit_h = size.height.0 + slop.top.0 + slop.bottom.0;
                    assert!(
                        hit_w >= min_hit && hit_h >= min_hit,
                        "{os:?} {expected_label} hit target should be >= {min_hit}, got {hit_w}x{hit_h}"
                    );
                }
                assert!(app.screen().matches(&format!("label:{expected_label} @reviewer")).unwrap());
                assert_eq!(app.screen().selected("id:open-reviewer").unwrap(), expected_selected);
                app.press("id:open-reviewer").unwrap();
            }
        }
    }

    #[component]
    fn SendingRoleHarness() -> impl IntoElement {
        let body = || {
            let sending = signal(true);
            let notice_card = move || {
                let card = RoleCard {
                    handle: "claude".into(),
                    label: "Claude Code".into(),
                    agent: "Claude Code".into(),
                    child: SessionId(if sending.get() { String::new() } else { "w42".into() }),
                    asked: "Review protocol changes".into(),
                    host: Some(icebow_proto::HostId("peer-1".into())),
                    computer: Some("ROCKYPC".into()),
                    sending: sending.get(),
                    read_only: true,
                    sending_since_ms: sending.get().then_some(1_000),
                };
                let live = (!sending.get()).then(|| RoleCardStatus {
                    state: SessionState::Running,
                    says: SharedString::from("Starting"),
                    viewing: false,
                    read_only: true,
                    blocked: false,
                });
                role_notice(&card, live.as_ref(), true, false)
            };
            let open_it: Rc<dyn Fn()> = Rc::new(|| {});
            view()
                .w(px(520.0))
                .gap_2()
                .child(automated_card(notice_card, |_| {}, view(), signal(false), Some(open_it)))
                .child(
                    nsh_base::button()
                        .test_id("ack-host")
                        .on_press(move || sending.set(false))
                        .child(label(|| SharedString::from("Ack"), Type::Meta)),
                )
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    #[test]
    fn sending_role_card_morphs_in_place_to_working_on_host_ack() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<SendingRoleHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(900.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();

        // In-flight state: Sending badge + transit summary + Prompt accessible, Open hidden.
        app.wait_for("Sending").unwrap();
        app.wait_for("Packing context \u{00b7} ROCKYPC\u{2026}").unwrap();
        app.wait_for("Read-only \u{00b7} ROCKYPC").unwrap();
        assert_eq!(app.screen().count("id:open-claude").unwrap(), 0);

        // Simulate host acknowledgement: morphs in place to Working + Starting + Open button.
        app.press("id:ack-host").unwrap();
        app.wait_for("Working").unwrap();
        app.wait_for("Starting").unwrap();
        app.wait_for("id:open-claude").unwrap();
        assert_eq!(app.screen().count("text:/^Sending$/").unwrap(), 0);
    }

    #[test]
    fn sending_role_card_keeps_consistent_height_across_sending_working_viewing_and_done() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Phase {
            Sending,
            WorkingOpen,
            WorkingViewing,
            Done,
        }

        #[component]
        fn RoleHeightBench() -> impl IntoElement {
            let body = || {
                let phase = signal(Phase::Sending);
                let make_card = move |read_only: bool| {
                    let notice_card = move || {
                        let p = phase.get();
                        let sending = p == Phase::Sending;
                        let card = RoleCard {
                            handle: "claude".into(),
                            label: "Claude Code".into(),
                            agent: "Claude Code".into(),
                            child: SessionId(if sending { String::new() } else { "w42".into() }),
                            asked: "Subagent \u{00b7} /code-review".into(),
                            host: None,
                            computer: None,
                            sending,
                            read_only,
                            sending_since_ms: sending.then_some(1_000),
                        };
                        let live = match p {
                            Phase::Sending => None,
                            Phase::WorkingOpen => Some(RoleCardStatus {
                                state: SessionState::Running,
                                says: SharedString::from("Subagent \u{00b7} /code-review"),
                                viewing: false,
                                read_only,
                                blocked: false,
                            }),
                            Phase::WorkingViewing => Some(RoleCardStatus {
                                state: SessionState::Running,
                                says: SharedString::from("Subagent \u{00b7} /code-review"),
                                viewing: true,
                                read_only,
                                blocked: false,
                            }),
                            Phase::Done => Some(RoleCardStatus {
                                state: SessionState::Done,
                                says: SharedString::from("Finished review."),
                                viewing: false,
                                read_only,
                                blocked: false,
                            }),
                        };
                        let mut built = role_notice(&card, live.as_ref(), true, false);
                        if !sending {
                            built.tag = SharedString::default();
                        }
                        built
                    };
                    let access_control = Some(
                        when(
                            move || read_only && phase.get() != Phase::Sending,
                            move || {
                                crate::ui::SidecarAccessPicker {
                                    handle: || SharedString::from("claude"),
                                    access: || icebow_proto::SidecarAccess::ReadOnly,
                                    computer: || None,
                                    can_retry: || false,
                                    align: Align::End,
                                    zone: crate::keybindings::NavZone::Session,
                                    test_id: SharedString::from("bench-access"),
                                    on_pick: |_, _| {},
                                }
                                .build()
                            },
                        )
                        .into_element(),
                    );
                    let open_it: Rc<dyn Fn()> = Rc::new(|| {});
                    automated_card_with(notice_card, |_| {}, view(), signal(false), Some(open_it), access_control)
                };

                view()
                    .w_full()
                    .px_4()
                    .gap_2()
                    .child(view().test_id("workspace-role-card").child(make_card(false)))
                    .child(view().test_id("readonly-role-card").child(make_card(true)))
                    .child(
                        view()
                            .flex_row()
                            .gap_2()
                            .child(
                                nsh_base::button()
                                    .test_id("to-working")
                                    .on_press(move || phase.set(Phase::WorkingOpen))
                                    .child(text("Working")),
                            )
                            .child(
                                nsh_base::button()
                                    .test_id("to-viewing")
                                    .on_press(move || phase.set(Phase::WorkingViewing))
                                    .child(text("Viewing")),
                            )
                            .child(
                                nsh_base::button()
                                    .test_id("to-done")
                                    .on_press(move || phase.set(Phase::Done))
                                    .child(text("Done")),
                            ),
                    )
            };
            if is_desktop() {
                nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
            } else {
                body().into_element()
            }
        }

        for (os, width, text_scale, expect_subject) in [
            (Os::MacOs, 552.0, 1.0, true),
            (Os::MacOs, 552.0, 1.3, false),
            (Os::MacOs, 492.0, 1.0, true),
            (Os::Ios, 1024.0, 1.0, true),
            (Os::Ios, 440.0, 1.0, false),
            (Os::Ios, 393.0, 1.0, false),
            (Os::Ios, 393.0, 1.3, false),
            (Os::Android, 360.0, 1.0, false),
            (Os::Android, 360.0, 1.3, false),
        ] {
            let mut config = EngineConfig::new(Root::of::<RoleHeightBench>());
            config.environment.os = os;
            config.environment.font_scale = text_scale;
            config.viewport = nsh_core::Size::new(Points(width), Points(600.0));
            let mut app = Headless::start(config).unwrap();

            app.wait_for("id:workspace-role-card >> text:Sending").unwrap();
            let ws_box = app.screen().layout("id:workspace-role-card").unwrap().unwrap().bounds;
            let ro_box = app.screen().layout("id:readonly-role-card").unwrap().unwrap().bounds;
            assert!(
                (ws_box.size.width.0 - (width - 32.0)).abs() < 1.0,
                "{os:?} ({width}px) card should follow viewport width, got {}",
                ws_box.size.width.0
            );
            let sending_ws = ws_box.size.height.0;
            let sending_ro = ro_box.size.height.0;

            let expected_subjects = if expect_subject { 1 } else { 0 };
            assert_eq!(
                app.screen().count("id:readonly-role-card >> text:Claude Code").unwrap(),
                expected_subjects,
                "{os:?} ({width}px @ {text_scale}x) subject visibility mismatch"
            );

            for (btn, wait_sel, phase_name) in [
                ("id:to-working", "id:workspace-role-card >> text:Open", "Working+Open"),
                ("id:to-viewing", "id:workspace-role-card >> text:Viewing", "Working+Viewing"),
                ("id:to-done", "id:workspace-role-card >> text:Finished review.", "Done"),
            ] {
                app.press(btn).unwrap();
                app.wait_for(wait_sel).unwrap();
                let ws_h = app.screen().layout("id:workspace-role-card").unwrap().unwrap().bounds.size.height.0;
                let ro_h = app.screen().layout("id:readonly-role-card").unwrap().unwrap().bounds.size.height.0;
                assert!(
                    (sending_ws - ws_h).abs() < 0.5,
                    "{os:?} ({width}px @ {text_scale}x) workspace card height changed from {sending_ws} (Sending) to {ws_h} ({phase_name})"
                );
                assert!(
                    (sending_ro - ro_h).abs() < 0.5,
                    "{os:?} ({width}px @ {text_scale}x) read-only card height changed from {sending_ro} (Sending) to {ro_h} ({phase_name})"
                );
            }
        }
    }

    #[test]
    fn automated_card_summary_stays_single_line_without_height_jump() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn HeightBench() -> impl IntoElement {
            let long = signal(false);
            let notice_card = move || AutomatedNotice {
                source: SharedString::from("@claude"),
                subject: Some(SharedString::from("Claude Code")),
                badge: Some(SharedString::from("Working")),
                summary: if long.get() {
                    SharedString::from(
                        "Row ids here aren't AUTOINCREMENT, so a deleted id can be reused. \
                         That makes any missed or deliberately kept reference matter across the entire store.",
                    )
                } else {
                    SharedString::from("Reading store.rs")
                },
                prompt: SharedString::from("Review the changes"),
                tone: Tone::Live,
                icon: Icon::Claude,
                tag: SharedString::default(),
                action: Some(CardAction::Viewing),
                mono_source: true,
            };
            let content = move || {
                view()
                    .w(px(460.0))
                    .gap_2()
                    .child(view().test_id("card-wrap").child(automated_card(
                        notice_card,
                        |_| {},
                        view(),
                        signal(false),
                        Some(Rc::new(|| {})),
                    )))
                    .child(
                        nsh_base::button()
                            .test_id("toggle-long")
                            .on_press(move || long.set(true))
                            .child(label(|| SharedString::from("Long"), Type::Meta)),
                    )
            };
            nsh_core::element::desktop::window().id("main").open(true).content(content)
        }

        let mut config = EngineConfig::new(Root::of::<HeightBench>());
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(600.0), Points(400.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("Reading store.rs").unwrap();
        let short_h = app.screen().layout("id:card-wrap").unwrap().unwrap().bounds.size.height.0;

        app.press("id:toggle-long").unwrap();
        app.wait_for("text:/Row ids here/").unwrap();
        let long_h = app.screen().layout("id:card-wrap").unwrap().unwrap().bounds.size.height.0;

        assert!(
            (short_h - long_h).abs() < 0.5,
            "automated card height must not jump when summary grows: short={short_h}, long={long_h}"
        );
    }
}
