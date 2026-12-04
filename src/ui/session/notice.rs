use gannet_proto::Quote;
use nsh_base::{text_view, theme};
use nsh_core::prelude::*;

use super::{
    turn::{kept_lines, quotable},
    words,
};
use crate::ui::{
    button::focus_ring,
    icons::{Icon, icon, icon_of},
    line::Fill,
    motion,
    text::{STRONG, Type, label},
    tokens::{self, Corner, Ink},
};

/// Severity/tone of an automated Gannet wake notice, mapped directly to semantic theme tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    /// Merge conflicts or items needing attention (`Ink::Attention`).
    Attention,
    /// CI failures (`theme().destructive`).
    Destructive,
    /// Review comments or general automated wakes (`Ink::Live`).
    Live,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AutomatedNotice {
    /// Short source name, e.g. `"PR Watch"`.
    pub source: SharedString,
    /// Optional subject reference, e.g. `"PR #139"`.
    pub subject: Option<SharedString>,
    /// Optional concise event badge, e.g. `"Merge conflict"`, `"CI failed"`, `"2 comments"`.
    pub badge: Option<SharedString>,
    /// Human-readable one-line summary of why Gannet woke the session.
    pub summary: SharedString,
    /// Full prompt sent to the agent (without the raw `(Gannet ...)` prefix).
    pub prompt: SharedString,
    pub tone: Tone,
}

/// Parses an automated Gannet wake prompt such as `(Gannet PR Watch)\n...` into a structured
/// [`AutomatedNotice`]. Returns `None` for ordinary user messages so they keep the standard bubble.
pub(super) fn parse_automated(text: &str) -> Option<AutomatedNotice> {
    let trimmed = text.trim_start();
    let (first_line, rest) = trimmed.split_once('\n')?;
    let header = first_line.trim();
    let inner = header.strip_prefix('(')?.strip_suffix(')')?;
    let source_raw = inner.strip_prefix("Gannet ")?.trim();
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
            subject: None,
            badge: None,
            summary: SharedString::from(fallback_summary(body)),
            prompt: SharedString::from(body.to_owned()),
            tone: Tone::Live,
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
        tone,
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
    }
}

fn badge_bg(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Attention => tokens::ink(Ink::AttentionWash),
        Tone::Destructive => theme().destructive.opacity(0.12),
        Tone::Live => tokens::ink(Ink::LiveWash),
    }
}

fn badge_fg(tone: Tone) -> AdaptiveColor {
    match tone {
        Tone::Attention => tokens::ink(Ink::AttentionText),
        Tone::Destructive => theme().destructive,
        Tone::Live => tokens::ink(Ink::Live),
    }
}

/// Option A + D: Left-aligned System Event Card for automated Gannet wakes, with a semantic accent
/// stripe, structured header + summary, and a collapsible prompt toggle.
pub(super) fn automated_card(
    notice: impl Fn() -> AutomatedNotice + Copy + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    acts: View,
    shown: Signal<bool>,
) -> impl IntoElement {
    let open = signal(false);
    let tone = move || notice().tone;
    let source = move || notice().source;
    let subject = move || notice().subject;
    let badge = move || notice().badge;
    let summary = move || notice().summary;
    let prompt = move || notice().prompt;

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
                .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Eye, 13.0)))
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
            label(|| SharedString::from("Auto-woke"), Type::Micro)
                .flex_shrink_0()
                .text_color(|| theme().muted_foreground),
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
                        words::reading(text_view(), move || kept_lines(&prompt()).into(), Vec::new(), Fill::Bubble)
                            .gap_1p5()
                            .text_size(px(tokens::prose() - 1.0))
                            .line_height(px(tokens::prose_line() - 1.0))
                            .text_color(|| theme().foreground),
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
        let raw = "(Gannet PR Watch)\nPR #139 now has merge conflicts with `main`. Merge `origin/main` (do not force-push), resolve the conflicts preserving intent without asking questions, run tests, and push.";
        let parsed = parse_automated(raw).expect("PR Watch conflict should parse");
        assert_eq!(parsed.source.as_ref(), "PR Watch");
        assert_eq!(parsed.subject.as_deref(), Some("PR #139"));
        assert_eq!(parsed.badge.as_deref(), Some("Merge conflict"));
        assert_eq!(parsed.summary.as_ref(), "PR #139 has merge conflicts with main");
        assert_eq!(parsed.tone, Tone::Attention);
        assert!(!parsed.prompt.starts_with("(Gannet PR Watch)"));
        assert!(parsed.prompt.starts_with("PR #139 now has merge conflicts"));
    }

    #[test]
    fn parses_pr_watch_ci_failure() {
        let raw = "(Gannet PR Watch)\nCI failed on PR #42 (build, test). Use `read_ci_logs` or check https://example.com, fix the cause, and push.";
        let parsed = parse_automated(raw).expect("PR Watch CI failure should parse");
        assert_eq!(parsed.subject.as_deref(), Some("PR #42"));
        assert_eq!(parsed.badge.as_deref(), Some("CI failed"));
        assert_eq!(parsed.summary.as_ref(), "CI failed on PR #42: build, test");
        assert_eq!(parsed.tone, Tone::Destructive);
    }

    #[test]
    fn parses_pr_watch_review_comments() {
        let raw = "(Gannet PR Watch)\n2 new review comment(s) on PR #88:\n- @alice (src/main.rs:10): Please rename this\n- @bob: Looks good otherwise\nAddress the feedback or explain why if a change is not appropriate.";
        let parsed = parse_automated(raw).expect("PR Watch review comments should parse");
        assert_eq!(parsed.subject.as_deref(), Some("PR #88"));
        assert_eq!(parsed.badge.as_deref(), Some("2 comments"));
        assert_eq!(parsed.summary.as_ref(), "2 new review comments on PR #88");
        assert_eq!(parsed.tone, Tone::Live);
    }

    #[test]
    fn parses_combined_pr_watch_events() {
        let raw = "(Gannet PR Watch)\nCI failed on PR #77 (lint). Use `read_ci_logs` or check https://example.com, fix the cause, and push.\n\nPR #77 now has merge conflicts with `main`. Merge `origin/main` (do not force-push), resolve the conflicts preserving intent without asking questions, run tests, and push.";
        let parsed = parse_automated(raw).expect("combined events should parse");
        assert_eq!(parsed.subject.as_deref(), Some("PR #77"));
        assert_eq!(parsed.badge.as_deref(), Some("CI failed"));
        assert_eq!(parsed.summary.as_ref(), "PR #77: CI failed · merge conflicts");
        assert_eq!(parsed.tone, Tone::Destructive);
    }

    #[test]
    fn ignores_normal_user_messages() {
        assert!(parse_automated("Fix the login bug").is_none());
        assert!(parse_automated("(note)\nPlease check this").is_none());
        assert!(parse_automated("(Gannet PR Watch)").is_none());
        assert!(parse_automated("(Gannet PR Watch)\n   ").is_none());
    }
}
