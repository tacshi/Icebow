use alton_proto::{CiState, StepStatus};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::step_drawer;
use crate::{
    timeline::completion::{Check, Completion},
    ui::{Ink, STRONG, Size, Type, Variant, button, ink, label},
};

fn summary(report: &Completion, changes: Option<u32>, files: u32, ci: Option<&(CiState, String)>) -> String {
    let mut facts = Vec::new();
    if let Some(n) = changes {
        facts.push(if n == 1 { "1 changed file".into() } else { format!("{n} changed files") });
    }
    if files > 0 {
        facts.push(format!("Session files · {files}"));
    }
    let (mut failed, mut ok, mut unknown) = (0, 0, 0);
    for check in report.latest() {
        if let Some((p, f)) = check.test_counts() {
            facts.push(format!("{p} passed, {f} failed"));
            if check.succeeded() || (check.failed() && f > 0) {
                continue;
            }
        }
        if check.failed() {
            failed += 1
        } else if check.succeeded() {
            ok += 1
        } else {
            unknown += 1
        }
    }
    if failed > 0 {
        facts.push(if failed == 1 { "1 check failed".into() } else { format!("{failed} checks failed") });
    }
    if unknown > 0 {
        facts.push(format!("{unknown} unconfirmed"));
    }
    if ok > 0 {
        facts.push(format!("{ok} exited 0"));
    }
    if report.checks.is_empty() && ci.is_none() {
        facts.push("No check commands recorded".into());
    }
    if let Some((state, commit)) = ci {
        let status = match state {
            CiState::Running => "CI running",
            CiState::Failed => "CI failed",
            CiState::Passed => "CI passed",
            CiState::Merged => "PR merged",
            _ => "CI unconfirmed",
        };
        let short = commit.chars().take(8).collect::<String>();
        facts.push(format!("{status} {short}").trim_end().to_owned());
    }
    facts.join(" · ")
}

fn evidence(check: Check) -> impl IntoElement {
    let result = if check.failed() {
        match check.detail.exit_code {
            Some(code) if code != 0 => format!("Failed · exit {code}"),
            _ => "Failed".to_owned(),
        }
    } else if check.succeeded() {
        "Exit 0".into()
    } else if check.detail.status == StepStatus::Running {
        "No final result".into()
    } else {
        "Exit unconfirmed".into()
    };
    let mut name = format!("{} · {result}", check.kind);
    if let Some((passed, failed)) = check.test_counts() {
        name.push_str(&format!(" · {passed} passed, {failed} failed"));
    }
    let name = SharedString::from(name);
    let detail = stored(check.detail);
    view().gap_1().child(label(name, Type::Step).font_weight(STRONG)).child(step_drawer(move || Some(detail.get())))
}

pub(crate) enum CompletionAction {
    Review,
    Changes,
    Files,
    Continue,
}

pub(crate) fn completion_card(
    report: Completion,
    ci: Option<(CiState, String)>,
    changes: Option<u32>,
    files: u32,
    open: Signal<Option<(alton_proto::SessionId, u64)>>,
    session: Stored<alton_proto::SessionId>,
    act: impl Fn(CompletionAction) + Copy + 'static,
) -> View {
    let answer = report.answer;
    let expanded =
        move || open.with(|key| key.as_ref().is_some_and(|(id, seq)| *id == session.get() && *seq == answer));
    let accepted = report.accepted;
    let title = if accepted { "Accepted" } else { "Review completion" };
    let failed = report.latest().any(|c| c.failed() || c.test_counts().is_some_and(|(_, failed)| failed > 0))
        || ci.as_ref().is_some_and(|(state, _)| *state == CiState::Failed);
    let toggle =
        button(Variant::Ghost, Size::Sm, move || SharedString::from(if expanded() { "Hide details" } else { title }))
            .test_id("completion-review")
            .on_press(move || open.set((!expanded()).then(|| (session.get(), answer))));
    let body = view().gap_1().border_t_1().border_color(|| theme().border).pt_2().child(
        view().flex_row().items_center().flex_wrap().gap_2().child(toggle).child(
            label(SharedString::from(summary(&report, changes, files, ci.as_ref())), Type::Meta)
                .text_color(move || if failed { ink(Ink::AttentionText) } else { theme().muted_foreground }),
        ),
    );
    let checks = stored(report.checks);
    let actions = view()
        .flex_row()
        .flex_wrap()
        .gap_2()
        .child(
            button(Variant::Default, Size::Sm, if accepted { "Undo acceptance" } else { "Accept answer" })
                .test_id("completion-accept")
                .on_press(move || act(CompletionAction::Review)),
        )
        .child(button(Variant::Ghost, Size::Sm, "Continue working").on_press(move || act(CompletionAction::Continue)));
    let mut links = view().flex_row().flex_wrap().gap_2();
    if let Some(n) = changes {
        let title = if n == 1 { "1 changed file".into() } else { format!("{n} changed files") };
        links = links.child(
            button(Variant::Ghost, Size::Sm, SharedString::from(title))
                .on_press(move || act(CompletionAction::Changes)),
        );
    }
    if files > 0 {
        links = links.child(
            button(Variant::Ghost, Size::Sm, SharedString::from(format!("Session files · {files}")))
                .on_press(move || act(CompletionAction::Files)),
        );
    }
    body.child(when(expanded, move || {
        let list = checks.get();
        if list.is_empty() {
            return label("No direct test, build or lint command found since your last message.", Type::Step)
                .into_element();
        }
        view()
            .gap_2()
            .child(label("Command results since your last message", Type::Step).font_weight(STRONG))
            .child(list.into_iter().map(evidence).collect::<Vec<_>>())
            .into_element()
    }))
    .child(links.style_when(move || !expanded() || (changes.is_none() && files == 0), |s| s.hidden()))
    .child(actions.style_when(move || !expanded(), |s| s.hidden()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alton_proto::StepDetail;

    #[test]
    fn completion_review_summarizes_latest_runs_per_directory_and_host() {
        let check = |cwd: &str, computer: &str, exit| Check {
            kind: "Test",
            detail: StepDetail {
                command: Some("cargo test".into()),
                cwd: Some(cwd.into()),
                computer: Some(computer.into()),
                exit_code: Some(exit),
                output: (exit == 0).then(|| "test result: ok. 12 passed; 0 failed; 0 ignored".into()),
                ..Default::default()
            },
        };
        let mut report = Completion {
            answer: 3,
            previous: 0,
            accepted: false,
            checks: vec![check("app", "Mac", 1), check("app", "Mac", 0)],
        };
        assert!(!report.latest().any(Check::failed));
        assert_eq!(
            summary(&report, Some(3), 2, Some(&(CiState::Passed, "abcdef1234".into()))),
            "3 changed files · Session files · 2 · 12 passed, 0 failed · CI passed abcdef12"
        );
        report.checks.push(check("web", "Mac", 1));
        assert!(summary(&report, None, 0, None).contains("1 check failed"));
        report.checks.push(check("app", "PC", 1));
        assert!(summary(&report, None, 0, None).contains("2 checks failed"));
        assert_eq!(report.latest().filter(|c| c.failed()).count(), 2);
        assert_eq!(report.checks.len(), 4);
    }
}
