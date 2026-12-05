use std::rc::Rc;

use alton_proto::{Quote, RoleHookEvent, SessionId, SessionState};
use nsh_base::{text_view, theme};
use nsh_core::prelude::*;

use super::{
    prose::{kept_lines, numbered_code_blocks, quotable},
    words,
};
use crate::{
    timeline::{RoleCard, RoleOfferCard, SpawnedCard},
    ui::{
        button::focus_ring,
        icons::{Icon, icon, icon_of},
        line::Fill,
        motion,
        text::{STRONG, Type, label},
        tokens::{self, Corner, Ink},
    },
};

/// Severity/tone of an automated Alton wake notice, mapped directly to semantic theme tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    /// Merge conflicts or items needing attention (`Ink::Attention`).
    Attention,
    /// CI failures (`theme().destructive`).
    Destructive,
    /// Review comments or general automated wakes (`Ink::Live`).
    Live,
    /// Something resting that asks nothing of the person, as a role sidecar that is done.
    Quiet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AutomatedNotice {
    /// Short source name, e.g. `"PR Watch"`.
    pub source: SharedString,
    /// Optional subject reference, e.g. `"PR #139"`.
    pub subject: Option<SharedString>,
    /// Optional concise event badge, e.g. `"Merge conflict"`, `"CI failed"`, `"2 comments"`.
    pub badge: Option<SharedString>,
    /// Human-readable one-line summary of why Alton woke the session.
    pub summary: SharedString,
    /// Full prompt sent to the agent (without the raw `(Alton ...)` prefix).
    pub prompt: SharedString,
    pub tone: Tone,
    /// What leads the header, and the word at its end: PR Watch's eye and "Auto-woke".
    pub icon: Icon,
    pub tag: SharedString,
    /// The word on the card's button when pressing it opens what the card is about.
    pub opens: Option<SharedString>,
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
            tag: SharedString::from("Auto-woke"),
            opens: None,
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
}

type RoleStatusFn = Rc<dyn Fn(&SessionId) -> Option<RoleCardStatus>>;
type RoleRanSinceFn = Rc<dyn Fn(&str, u64) -> Option<SessionId>>;
type RoleRunFn = Rc<dyn Fn(&str, &str)>;
type SendToMainFn = Rc<dyn Fn(&str)>;

/// How role cards in a timeline learn of their sidecars and open them beside the chat.
#[derive(Clone)]
pub struct RoleCards {
    pub status: RoleStatusFn,
    pub open: Rc<dyn Fn(&SessionId)>,
    /// The sidecar of a role (by handle) in this session that has begun a turn since a moment
    /// (ms): the run an offer from then led to.
    pub ran_since: RoleRanSinceFn,
    /// Runs a role (by handle) in this session with what it is asked.
    pub run: RoleRunFn,
    /// When the timeline is a `@role` sidecar, hands a reply's words back to the parent main
    /// session's composer as a quoted draft. `None` on non-sidecar timelines.
    pub send_to_main: Option<SendToMainFn>,
}

/// A role's hook offering to run it, in the same grammar: `@reviewer · After changes`, why, what
/// it would be asked as the prompt, and Run; once run, Open, to its sidecar.
pub(super) fn role_offer_notice(card: &RoleOfferCard, ran: bool) -> AutomatedNotice {
    let when = match card.event {
        RoleHookEvent::OnPlanProposal => "On a plan",
        RoleHookEvent::OnCiFail => "On CI fail",
        RoleHookEvent::AfterTurnWithChanges => "After changes",
    };
    AutomatedNotice {
        source: SharedString::from(format!("@{}", card.handle)),
        subject: Some(SharedString::from(when)),
        summary: card.why.clone(),
        prompt: card.ask.clone(),
        icon: Icon::At,
        tag: SharedString::from(if ran { "Ran" } else { "Offered" }),
        opens: Some(SharedString::from(if ran { "Open" } else { "Run" })),
        ..AutomatedNotice::new(if ran { Tone::Quiet } else { Tone::Live })
    }
}

/// A `@role` sidecar's card in the main timeline, in PR Watch's grammar: `@reviewer · Codex`, its
/// state as the badge, "Read-only" as the tag, what it says now, and what it was asked as the
/// prompt.
pub(super) fn role_notice(card: &RoleCard, status: Option<&RoleCardStatus>) -> AutomatedNotice {
    let (badge, tone) = match status.map(|status| status.state) {
        Some(SessionState::Running) => (Some("Working"), Tone::Live),
        Some(SessionState::Waiting) => (Some("Needs you"), Tone::Attention),
        Some(SessionState::Stopped) => (Some("Stopped"), Tone::Destructive),
        _ => (None, Tone::Quiet),
    };
    let says = status.map(|status| status.says.clone()).filter(|says| !says.trim().is_empty());
    let read_only = status.is_none_or(|status| status.read_only);
    AutomatedNotice {
        source: SharedString::from(format!("@{}", card.handle)),
        subject: (!card.agent.is_empty()).then(|| card.agent.clone()),
        badge: badge.map(SharedString::from),
        summary: says.unwrap_or_else(|| card.asked.clone()),
        prompt: card.asked.clone(),
        icon: Icon::At,
        tag: SharedString::from(if read_only { "Read-only" } else { "" }),
        opens: Some(SharedString::from(if status.is_some_and(|status| status.viewing) { "Viewing" } else { "Open" })),
        ..AutomatedNotice::new(tone)
    }
}

/// A child session started via `start_session`, shown inline in the parent timeline with live
/// provider/model metadata, status badge, optional swap attribution, and one-tap Open.
pub(super) fn spawned_notice(card: &SpawnedCard, status: Option<&RoleCardStatus>) -> AutomatedNotice {
    let (badge, tone) = match status.map(|status| status.state) {
        Some(SessionState::Running) => (Some("Working"), Tone::Live),
        Some(SessionState::Waiting) => (Some("Needs you"), Tone::Attention),
        Some(SessionState::Stopped) => (Some("Stopped"), Tone::Destructive),
        Some(SessionState::Done) => (Some("Done"), Tone::Quiet),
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
        SharedString::from(format!("Swapped from {}", card.swapped_from))
    } else {
        SharedString::default()
    };
    let says = status.map(|status| status.says.clone()).filter(|says| !says.trim().is_empty());
    let opens = card
        .here
        .then(|| SharedString::from(if status.is_some_and(|status| status.viewing) { "Viewing" } else { "Open" }));
    let icon = if card.agent.is_empty() { Icon::Agent } else { Icon::of_agent(&card.agent) };
    AutomatedNotice {
        source,
        subject,
        badge: badge.map(SharedString::from),
        summary: says.unwrap_or_else(|| card.asked.clone()),
        prompt: card.asked.clone(),
        icon,
        tag,
        opens,
        ..AutomatedNotice::new(tone)
    }
}

/// Parses an automated Alton wake prompt such as `(Alton PR Watch)\n...` into a structured
/// [`AutomatedNotice`]. Returns `None` for ordinary user messages so they keep the standard bubble.
pub(super) fn parse_automated(text: &str) -> Option<AutomatedNotice> {
    let trimmed = text.trim_start();
    let (first_line, rest) = trimmed.split_once('\n')?;
    let header = first_line.trim();
    let inner = header.strip_prefix('(')?.strip_suffix(')')?;
    let source_raw = inner.strip_prefix("Alton ")?.trim();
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
            source: SharedString::from(source_raw.to_owned()),
            summary: SharedString::from(fallback_summary(body)),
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
    let pr_label = pr.as_ref().map_or_else(|| "This PR".to_owned(), |num| format!("PR #{num}"));

    let event_count = usize::from(has_ci) + usize::from(has_conflict) + usize::from(comment_count.is_some());

    let (tone, badge, summary) = if event_count == 0 {
        (Tone::Live, None, fallback_summary(body))
    } else if event_count > 1 {
        let mut labels = Vec::new();
        if has_ci {
            labels.push("CI failed".to_owned());
        }
        if has_conflict {
            labels.push("merge conflicts".to_owned());
        }
        if let Some(n) = comment_count {
            labels.push(if n == 1 { "1 review comment".to_owned() } else { format!("{n} review comments") });
        }
        let tone = if has_ci {
            Tone::Destructive
        } else if has_conflict {
            Tone::Attention
        } else {
            Tone::Live
        };
        let badge = if has_ci { "CI failed" } else { "Merge conflict" };
        (tone, Some(SharedString::from(badge)), format!("{pr_label}: {}", labels.join(" · ")))
    } else if has_ci {
        let summary = match ci_checks {
            Some(checks) => format!("CI failed on {pr_label}: {checks}"),
            None => format!("CI failed on {pr_label}"),
        };
        (Tone::Destructive, Some(SharedString::from("CI failed")), summary)
    } else if has_conflict {
        let summary = match conflict_base {
            Some(base) => format!("{pr_label} has merge conflicts with {base}"),
            None => format!("{pr_label} has merge conflicts"),
        };
        (Tone::Attention, Some(SharedString::from("Merge conflict")), summary)
    } else {
        let n = comment_count.unwrap_or(1);
        let badge = if n == 1 { "1 comment".to_owned() } else { format!("{n} comments") };
        let summary = if n == 1 {
            format!("1 new review comment on {pr_label}")
        } else {
            format!("{n} new review comments on {pr_label}")
        };
        (Tone::Live, Some(SharedString::from(badge)), summary)
    };

    AutomatedNotice {
        source: SharedString::from("PR Watch"),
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
    sentence.replace('`', "")
}

fn accent_color(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Attention => tokens::ink(Ink::Attention),
        Tone::Destructive => theme().destructive,
        Tone::Live => tokens::ink(Ink::Live),
        Tone::Quiet => theme().muted_foreground.opacity(0.45),
    }
}

fn badge_bg(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Attention => tokens::ink(Ink::AttentionWash),
        Tone::Destructive => theme().destructive.opacity(0.12),
        Tone::Live => tokens::ink(Ink::LiveWash),
        Tone::Quiet => theme().muted,
    }
}

fn badge_fg(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Attention => tokens::ink(Ink::AttentionText),
        Tone::Destructive => theme().destructive,
        Tone::Live => tokens::ink(Ink::Live),
        Tone::Quiet => theme().muted_foreground,
    }
}

/// Option A + D: Left-aligned System Event Card for automated Alton wakes, with a semantic accent
/// stripe, structured header + summary, and a collapsible prompt toggle.
pub(super) fn automated_card(
    notice: impl Fn() -> AutomatedNotice + Copy + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    acts: View,
    shown: Signal<bool>,
    open_it: Option<Rc<dyn Fn()>>,
) -> impl IntoElement {
    let open = signal(false);
    let tone = move || notice().tone;
    let source = move || notice().source;
    let subject = move || notice().subject;
    let badge = move || notice().badge;
    let summary = move || notice().summary;
    let prompt = move || notice().prompt;
    let tag = move || notice().tag;
    let opens = move || notice().opens.unwrap_or_default();

    let badge_view = when(
        move || badge().is_some(),
        move || {
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_0p5()
                .rounded_full()
                .bg(move || badge_bg(tone()))
                .child(view().size(px(5.0)).rounded_full().bg(move || accent_color(tone())))
                .child(
                    label(move || badge().unwrap_or_default(), Type::Micro)
                        .font_weight(STRONG)
                        .text_color(move || badge_fg(tone())),
                )
        },
    );

    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .flex_1()
                .child(view().text_color(|| theme().muted_foreground).child(icon_of(move || notice().icon, 13.0)))
                .child(label(source, Type::Meta).font_weight(STRONG).text_color(|| theme().foreground))
                .child(when(
                    move || subject().is_some(),
                    move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(
                                label(|| SharedString::from("\u{00b7}"), Type::Meta)
                                    .text_color(|| theme().muted_foreground),
                            )
                            .child(
                                label(move || subject().unwrap_or_default(), Type::Meta)
                                    .tabular_nums()
                                    .text_color(|| theme().muted_foreground),
                            )
                    },
                ))
                .child(badge_view),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .child(label(tag, Type::Micro).text_color(|| theme().muted_foreground))
                .child(open_it.map(|open_it| {
                    nsh_base::button()
                        .flex_row()
                        .items_center()
                        .gap_0p5()
                        .px_2()
                        .py_0p5()
                        .min_h(px(if tokens::fingers() { tokens::small() } else { 0.0 }))
                        .rounded(|| tokens::corner(Corner::Small))
                        .bg(|| theme().muted)
                        .text_color(|| theme().foreground)
                        .hover(|s| s.bg(|| theme().accent))
                        .focus_visible(focus_ring)
                        .test_id(&format!("open-{}", untracked(source).trim_start_matches('@')))
                        .accessibility_label(move || Some(SharedString::from(format!("{} {}", opens(), source()))))
                        .on_press(move || open_it())
                        .child(label(opens, Type::Micro).font_weight(STRONG))
                        .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronRight, 11.0)))
                })),
        );

    let toggle = nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1()
        .py_1()
        .pr_2()
        .min_h(px(if tokens::fingers() { tokens::small() } else { 0.0 }))
        .self_start()
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            Some(SharedString::from(if open.get() {
                "Hide prompt sent to the agent"
            } else {
                "Show prompt sent to the agent"
            }))
        })
        .on_press(move || open.update(|v| *v = !*v))
        .child(icon_of(move || if open.get() { Icon::ChevronDown } else { Icon::ChevronRight }, 13.0))
        .child(label(move || SharedString::from(if open.get() { "Hide prompt" } else { "Prompt" }), Type::Micro));

    let expanded = when(
        move || open.get(),
        move || {
            view().mt_1().pt_2p5().border_t(px(1.0)).border_color(|| theme().border.opacity(0.75)).child(
                view()
                    .rounded(|| tokens::corner(Corner::Medium))
                    .bg(|| theme().muted.opacity(0.55))
                    .px_3()
                    .py_2p5()
                    .child(quotable(
                        numbered_code_blocks(words::reading(
                            text_view(),
                            move || kept_lines(&prompt()).into(),
                            Vec::new(),
                            Fill::Bubble,
                        ))
                        .gap_1p5()
                        .text_size(px(tokens::prose() - 1.0))
                        .line_height(px(tokens::prose_line() - 1.0))
                        .text_color(|| theme().foreground),
                        prompt,
                        on_ask,
                    )),
            )
        },
    );

    let card = view()
        .w_full()
        .flex_row()
        .rounded(|| tokens::corner(Corner::Large))
        .overflow_hidden()
        .bg(|| theme().card)
        .border_1()
        .border_color(|| theme().border)
        .child(view().w(px(3.5)).flex_shrink_0().bg(move || accent_color(tone())))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .px_3p5()
                .py_2p5()
                .gap_1p5()
                .child(header)
                .child(label(summary, Type::Step).text_pretty().text_color(|| theme().foreground))
                .child(toggle)
                .child(expanded),
        );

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
        let raw = "(Alton PR Watch)\nPR #139 now has merge conflicts with `main`. Merge `origin/main` (do not force-push), resolve the conflicts preserving intent without asking questions, run tests, and push.";
        let parsed = parse_automated(raw).expect("PR Watch conflict should parse");
        assert_eq!(parsed.source.as_ref(), "PR Watch");
        assert_eq!(parsed.subject.as_deref(), Some("PR #139"));
        assert_eq!(parsed.badge.as_deref(), Some("Merge conflict"));
        assert_eq!(parsed.summary.as_ref(), "PR #139 has merge conflicts with main");
        assert_eq!(parsed.tone, Tone::Attention);
        assert!(!parsed.prompt.starts_with("(Alton PR Watch)"));
        assert!(parsed.prompt.starts_with("PR #139 now has merge conflicts"));
    }

    #[test]
    fn parses_pr_watch_ci_failure() {
        let raw = "(Alton PR Watch)\nCI failed on PR #42 (build, test). Use `read_ci_logs` or check https://example.com, fix the cause, and push.";
        let parsed = parse_automated(raw).expect("PR Watch CI failure should parse");
        assert_eq!(parsed.subject.as_deref(), Some("PR #42"));
        assert_eq!(parsed.badge.as_deref(), Some("CI failed"));
        assert_eq!(parsed.summary.as_ref(), "CI failed on PR #42: build, test");
        assert_eq!(parsed.tone, Tone::Destructive);
    }

    #[test]
    fn parses_pr_watch_review_comments() {
        let raw = "(Alton PR Watch)\n2 new review comment(s) on PR #88:\n- @alice (src/main.rs:10): Please rename this\n- @bob: Looks good otherwise\nAddress the feedback or explain why if a change is not appropriate.";
        let parsed = parse_automated(raw).expect("PR Watch review comments should parse");
        assert_eq!(parsed.subject.as_deref(), Some("PR #88"));
        assert_eq!(parsed.badge.as_deref(), Some("2 comments"));
        assert_eq!(parsed.summary.as_ref(), "2 new review comments on PR #88");
        assert_eq!(parsed.tone, Tone::Live);
    }

    #[test]
    fn parses_combined_pr_watch_events() {
        let raw = "(Alton PR Watch)\nCI failed on PR #77 (lint). Use `read_ci_logs` or check https://example.com, fix the cause, and push.\n\nPR #77 now has merge conflicts with `main`. Merge `origin/main` (do not force-push), resolve the conflicts preserving intent without asking questions, run tests, and push.";
        let parsed = parse_automated(raw).expect("combined events should parse");
        assert_eq!(parsed.subject.as_deref(), Some("PR #77"));
        assert_eq!(parsed.badge.as_deref(), Some("CI failed"));
        assert_eq!(parsed.summary.as_ref(), "PR #77: CI failed · merge conflicts");
        assert_eq!(parsed.tone, Tone::Destructive);
    }

    #[test]
    fn a_role_card_reads_as_a_notice_of_its_sidecar() {
        let card = RoleCard {
            handle: "reviewer".into(),
            label: "Reviewer".into(),
            agent: "Codex".into(),
            child: SessionId("w9".into()),
            asked: "Review the changes".into(),
        };
        let status = |state, says: &str, viewing| RoleCardStatus {
            state,
            says: SharedString::from(says.to_owned()),
            viewing,
            read_only: true,
        };
        let working = role_notice(&card, Some(&status(SessionState::Running, "Reading store.rs", false)));
        assert_eq!(working.source.as_ref(), "@reviewer");
        assert_eq!(working.subject.as_deref(), Some("Codex"));
        assert_eq!(working.badge.as_deref(), Some("Working"));
        assert_eq!(working.tone, Tone::Live);
        assert_eq!(working.summary.as_ref(), "Reading store.rs");
        assert_eq!(working.prompt.as_ref(), "Review the changes");
        assert_eq!((working.tag.as_ref(), working.icon), ("Read-only", Icon::At));
        assert_eq!(working.opens.as_deref(), Some("Open"));

        let done = role_notice(&card, Some(&status(SessionState::Done, "", true)));
        assert_eq!((done.badge, done.tone), (None, Tone::Quiet));
        assert_eq!(done.summary.as_ref(), "Review the changes");
        assert_eq!(done.opens.as_deref(), Some("Viewing"));
    }

    #[test]
    fn a_role_offer_reads_as_a_notice_to_run_it_then_to_open_it() {
        let card = RoleOfferCard {
            handle: "reviewer".into(),
            label: "Reviewer".into(),
            event: RoleHookEvent::AfterTurnWithChanges,
            why: "Turn 2 changed 2 files (5 lines)".into(),
            ask: "Review the latest changes.".into(),
            at: 1,
        };
        let offered = role_offer_notice(&card, false);
        assert_eq!(offered.source.as_ref(), "@reviewer");
        assert_eq!(offered.subject.as_deref(), Some("After changes"));
        assert_eq!(offered.summary.as_ref(), "Turn 2 changed 2 files (5 lines)");
        assert_eq!(offered.prompt.as_ref(), "Review the latest changes.");
        assert_eq!(
            (offered.tag.as_ref(), offered.opens.as_deref(), offered.tone),
            ("Offered", Some("Run"), Tone::Live)
        );
        let ran = role_offer_notice(&RoleOfferCard { event: RoleHookEvent::OnPlanProposal, ..card.clone() }, true);
        assert_eq!(ran.subject.as_deref(), Some("On a plan"));
        assert_eq!((ran.tag.as_ref(), ran.opens.as_deref(), ran.tone), ("Ran", Some("Open"), Tone::Quiet));
        let ci = role_offer_notice(&RoleOfferCard { event: RoleHookEvent::OnCiFail, ..card }, false);
        assert_eq!(ci.subject.as_deref(), Some("On CI fail"));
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
        };
        let working = spawned_notice(&card, Some(&status));
        assert_eq!(working.source.as_ref(), "w145");
        assert_eq!(working.subject.as_deref(), Some("Claude Code · Sonnet 4.6 · Medium"));
        assert_eq!(working.badge.as_deref(), Some("Working"));
        assert_eq!(working.tone, Tone::Live);
        assert_eq!(working.tag.as_ref(), "Swapped from Opus 4.6");
        assert_eq!(working.summary.as_ref(), "Reading errand/mod.rs");
        assert_eq!(working.opens.as_deref(), Some("Open"));
        assert_eq!(working.icon, Icon::Claude);
    }

    #[test]
    fn ignores_normal_user_messages() {
        assert!(parse_automated("Fix the login bug").is_none());
        assert!(parse_automated("(note)\nPlease check this").is_none());
        assert!(parse_automated("(Alton PR Watch)").is_none());
        assert!(parse_automated("(Alton PR Watch)\n   ").is_none());
    }
}
