//! What is asked before a pull request is merged: the title of the commit it makes, how it is made,
//! and whether to merge it despite what speaks against that.

use icebow_proto::{Call, ForgeKind, MergeMethod, PullDetail, SessionId};
use nsh_core::prelude::*;

use super::{
    auto_merge::method_into,
    panel::{PanelKeys, cancel_button, panel_block, submit_button},
    shown::Shown,
    steps::Doubt,
};
use crate::{
    host::ForgeAct,
    i18n::tr,
    ui::{SegmentedStyle, gh_line_field, gh_warning, segmented},
};

/// The title its commit has unless another is typed, as the code hosts write it.
fn default_title(pull: &PullDetail) -> String {
    let of = &pull.summary;
    let mark = if of.forge == ForgeKind::GitLab { '!' } else { '#' };
    format!("{} ({mark}{})", of.title.trim(), of.number)
}

const METHODS: [(&str, MergeMethod, &str); 3] = [
    ("squash", MergeMethod::Squash, "app.github_detail.squash"),
    ("merge", MergeMethod::Merge, "app.github_detail.merge"),
    ("rebase", MergeMethod::Rebase, "app.github_detail.rebase"),
];

/// Asks how to merge `pull`, as it is now: it is merged only while its last commit is still the one
/// shown as this was asked. With a `waiter` it is that session's computer that merges it, once its
/// checks pass. `merged` goes on from it as soon as it is asked to be merged.
pub(super) fn merge_panel(
    shown: Shown,
    pull: PullDetail,
    waiter: Option<SessionId>,
    close: impl Fn() + Copy + 'static,
    merged: impl Fn() + Copy + 'static,
) -> View {
    let doubt = Doubt::about(&pull).filter(|_| waiter.is_none());
    let default = SharedString::from(default_title(&pull));
    let title = signal(default.to_string());
    let method = signal(pull.allowed_merge_methods.first().copied().unwrap_or(MergeMethod::Squash));
    let can_title = pull.capabilities.merge_title;
    let titled = move || can_title && method.get() != MergeMethod::Rebase;
    let waits = waiter.is_some();

    let methods: Vec<_> = METHODS
        .into_iter()
        .filter(|(_, method, _)| pull.allowed_merge_methods.contains(method))
        .map(|(key, _, says)| (key, None, tr(says)))
        .collect();
    let base = stored(pull.summary.base_branch.clone());
    let ask = stored((pull, waiter, default));
    let call = move || {
        let (pull, waiter, default) = ask.get();
        let (project, number, method) = (shown.project(), shown.number(), method.get_untracked());
        let expected_head_sha = pull.summary.head_sha;
        let title = match title.get_untracked().trim() {
            _ if !untracked(titled) => String::new(),
            "" => default.to_string(),
            typed => typed.to_owned(),
        };
        if let Some(session) = waiter {
            let call = Call::GitHubAutoMerge { project, session, number, expected_head_sha, method, title };
            (ForgeAct::AutoMerge, call)
        } else {
            let session = pull.summary.linked_sessions.first().cloned();
            (ForgeAct::Merge, Call::GitHubMerge { project, number, expected_head_sha, method, title, session })
        }
    };
    let submit = move || {
        batch(|| {
            let (act, call) = call();
            let asked = shown.act(act, call);
            if asked {
                close();
                if !waits {
                    merged();
                }
            }
            asked
        })
    };
    let keys = PanelKeys::register(submit, close);

    let warning = doubt.map(|doubt| {
        gh_warning(tr(match doubt {
            Doubt::Unapproved => "app.github_detail.not_approved_yet",
            Doubt::ChecksFailed => "app.github_detail.some_checks_failed",
            Doubt::ChecksRunning => "app.github_detail.some_checks_are_running",
        }))
    });
    let title_field = when(titled, move || {
        gh_line_field(
            || tr("app.github_detail.commit_title"),
            ask.with(|(_, _, default)| default.clone()),
            move || title.get(),
            move |text| title.set(text),
            close,
        )
    });
    let method_picks = (methods.len() > 1).then(|| {
        let key_of = |method| METHODS.iter().find(|(_, m, _)| *m == method).map_or("squash", |(key, ..)| *key);
        let choose = move |key: &'static str| {
            if let Some((_, chosen, _)) = METHODS.iter().find(|(k, ..)| *k == key) {
                method.set(*chosen);
            }
        };
        let name = "app.github_detail.merge_method";
        segmented(name, SegmentedStyle::Compact, methods, move || key_of(method.get()), choose)
    });
    let says = tr(match (waits, doubt) {
        (true, _) => "app.github_detail.merge_when_checks_pass",
        (false, None) => "app.github_detail.confirm_merge",
        (false, Some(Doubt::ChecksRunning)) => "app.github_detail.merge_now",
        (false, Some(_)) => "app.github_detail.merge_anyway",
    });
    let actions = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(submit_button(says, keys, || true, submit))
        .child(cancel_button(keys, close))
        .child(method_picks);
    panel_block(
        move || base.with(|base| method_into(method.get(), base)),
        view().gap_2p5().child(warning).child(title_field).child(actions),
    )
}

#[cfg(test)]
mod tests {
    use icebow_proto::PullSummary;

    use super::*;

    #[test]
    fn the_commit_is_titled_as_its_code_host_would() {
        let title = |forge| {
            let summary = PullSummary { number: 7, title: "Fix the tide ".into(), forge, ..PullSummary::default() };
            default_title(&PullDetail { summary, ..PullDetail::default() })
        };
        assert_eq!(title(ForgeKind::GitHub), "Fix the tide (#7)");
        assert_eq!(title(ForgeKind::GitLab), "Fix the tide (!7)");
    }
}
