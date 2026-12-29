//! What is asked before a pull request is merged: the title of the commit it makes, how it is made,
//! and whether to merge it despite what speaks against that.

use std::time::Duration;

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
    ui::{NavFocusable, Pick, PickStyle, Size, Variant, button, gh_line_field, gh_warning, pick},
};

/// How long it cannot be merged now for once the buttons moved under the pointer.
const BUTTONS_SETTLE: Duration = Duration::from_millis(800);

/// Who can merge a pull request once its checks pass.
#[derive(Clone, Copy)]
pub(super) struct Waiting {
    /// Whether waiting is what was chosen, rather than merging now.
    pub(super) asked: bool,
    /// The session whose computer would do it, while there are checks to wait for.
    pub(super) by: Memo<Option<SessionId>>,
}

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
/// shown as this was asked. While someone is `waiting`, it is that session's computer that merges it,
/// once its checks pass. `linked` is the session it belongs to by the time it is merged.
pub(super) fn merge_panel(
    shown: Shown,
    pull: PullDetail,
    waiting: Waiting,
    linked: impl Fn() -> Option<SessionId> + Copy + 'static,
    close: impl Fn() + Copy + 'static,
) -> View {
    let waiter = signal(waiting.by.get_untracked().filter(|_| waiting.asked));
    let waits = computed(move || waiter.with(Option::is_some));
    let waits_only = waits.get_untracked();
    let doubt = Doubt::about(&pull).filter(|_| !waits_only);
    let default = SharedString::from(default_title(&pull));
    let title = signal(default.to_string());
    let method = signal(pull.allowed_merge_methods.first().copied().unwrap_or(MergeMethod::Squash));
    let can_title = pull.capabilities.merge_title;
    let has_titled_method = can_title
        && (pull.allowed_merge_methods.is_empty()
            || pull.allowed_merge_methods.iter().any(|m| *m != MergeMethod::Rebase));
    let titled = move || can_title && method.get() != MergeMethod::Rebase;

    // Checks that show up only now are still offered to be waited for. Once offered, waiting stays so.
    // That moves the buttons: a press meant for the one that was there must not merge.
    let moved = signal(false);
    if !waits_only && !doubt.is_some_and(Doubt::is_of_checks_to_wait_for) {
        effect(move || {
            let Some(session) = waiting.by.get() else { return };
            if waits.get_untracked() {
                return;
            }
            batch(|| {
                moved.set(true);
                waiter.set(Some(session));
            });
        });
        effect(move || {
            if moved.get() {
                set_timeout(BUTTONS_SETTLE, move || moved.set(false));
            }
        });
    }

    let methods: Vec<_> =
        METHODS.into_iter().filter(|(_, method, _)| pull.allowed_merge_methods.contains(method)).collect();
    let base = stored(pull.summary.base_branch.clone());
    let ask = stored((pull.summary.head_sha, default));
    let titled_as = move || match title.get_untracked().trim() {
        _ if !untracked(titled) => String::new(),
        "" => ask.with(|(_, default)| default.to_string()),
        typed => typed.to_owned(),
    };
    let merge_now = move || {
        if moved.get_untracked() {
            return false;
        }
        let call = Call::GitHubMerge {
            project: shown.project(),
            number: shown.number(),
            expected_head_sha: ask.with(|(head_sha, _)| head_sha.clone()),
            method: method.get_untracked(),
            title: titled_as(),
            session: linked(),
        };
        batch(|| {
            let asked = shown.act(ForgeAct::Merge, call);
            if asked {
                close();
            }
            asked
        })
    };
    let wait = move |session: SessionId| {
        let call = Call::GitHubAutoMerge {
            project: shown.project(),
            session,
            number: shown.number(),
            expected_head_sha: ask.with(|(head_sha, _)| head_sha.clone()),
            method: method.get_untracked(),
            title: titled_as(),
        };
        batch(|| {
            let asked = shown.act(ForgeAct::AutoMerge, call);
            if asked {
                close();
            }
            asked
        })
    };
    let submit = move || match waiter.get_untracked() {
        Some(session) => wait(session),
        None => merge_now(),
    };
    let keys = PanelKeys::register(submit, close);

    let warning = doubt.map(|doubt| {
        let says = match doubt {
            Doubt::Unapproved => "app.github_detail.not_approved_yet",
            Doubt::ChecksFailed => "app.github_detail.some_checks_failed",
            Doubt::ChecksRunning => "app.github_detail.some_checks_are_running",
            Doubt::ChecksToCome => "app.github_detail.waiting_for_checks_to_start",
        };
        when(move || !waits.get(), move || gh_warning(tr(says)))
    });
    let title_field = has_titled_method.then(|| {
        let disabled = move || !titled();
        gh_line_field(
            || tr("app.github_detail.commit_title"),
            move || {
                if disabled() {
                    tr("app.github_detail.rebase_keeps_commit_titles")
                } else {
                    ask.with(|(_, default)| default.clone())
                }
            },
            move || if disabled() { String::new() } else { title.get() },
            disabled,
            move |text| {
                if !untracked(disabled) {
                    title.set(text);
                }
            },
            close,
        )
    });
    let method_picks = (methods.len() > 1).then(|| {
        let methods = stored(methods);
        let key_of = |method| METHODS.iter().find(|(_, m, _)| *m == method).map_or("squash", |(key, ..)| *key);
        let all = move || {
            methods.with(|all| {
                all.iter()
                    .map(|(key, _, says)| Pick { key: (*key).into(), name: tr(says), about: SharedString::default() })
                    .collect()
            })
        };
        let choose = move |key: &SharedString| {
            if let Some((_, chosen, _)) = METHODS.iter().find(|(k, ..)| *k == key.as_str()) {
                method.set(*chosen);
            }
        };
        pick(
            PickStyle::Compact,
            || tr("app.github_detail.merge_method"),
            all,
            move || SharedString::from(key_of(method.get())),
            || false,
            choose,
        )
    });
    let says = move || {
        tr(match doubt {
            _ if waits.get() => "app.github_detail.auto_merge",
            None => "app.github_detail.confirm_merge",
            Some(Doubt::ChecksRunning | Doubt::ChecksToCome) => "app.github_detail.merge_now",
            Some(_) => "app.github_detail.merge_anyway",
        })
    };
    let rather_now = when(
        move || waits.get() && !waits_only,
        move || {
            let settled = move || !moved.get();
            button(Variant::Default, Size::Sm, tr("app.github_detail.merge_now"))
                .disabled(move || !settled())
                .on_press(move || {
                    let _ = merge_now();
                })
                .nav_focus_in_scope_when(3, 20, false, settled, merge_now)
        },
    );
    let actions = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(submit_button(says, keys, || true, submit))
        .child(rather_now)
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
