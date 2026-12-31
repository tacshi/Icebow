//! The head of the pull request or issue shown: what it is, how it stands, and the way to its
//! neighbours in the list.

use icebow_proto::{IssueSummary, PullSummary};
use nsh_core::prelude::*;

use super::{conversation::live_age, facts, shown::Shown};
use crate::{
    host::Host,
    i18n::tr,
    keybindings::ActionId,
    screens::github::{repos::which_one, state::Open},
    ui::{
        GhFact, Icon, NavFocusable, STRONG, Type, action_tooltip, gh_detail_head, gh_facts, is_safe_http_url, label,
        small_icon_button,
    },
};

/// What a head tells of a pull request or an issue, whichever it is.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Headed {
    number: u64,
    title: String,
    author: String,
    url: String,
    updated_ms: u64,
    pub(super) facts: Vec<GhFact>,
    pub(super) labels: Vec<String>,
}

impl Headed {
    pub(super) fn pull(of: &PullSummary, facts: Vec<GhFact>) -> Self {
        Self {
            number: of.number,
            title: of.title.clone(),
            author: of.author.clone(),
            url: of.url.clone(),
            updated_ms: of.updated_ms,
            facts,
            labels: Vec::new(),
        }
    }

    pub(super) fn issue(of: &IssueSummary) -> Self {
        Self {
            number: of.number,
            title: of.title.clone(),
            author: of.author.clone(),
            url: of.url.clone(),
            updated_ms: of.updated_ms,
            facts: facts::of_issue(of),
            labels: of.labels.clone(),
        }
    }

    /// What the list says of the one shown, while the rest is on its way.
    pub(super) fn listed(shown: Shown) -> Option<Self> {
        untracked(|| shown.listed(|of| Self::pull(of, facts::of_listed_pull(of)), Self::issue))
    }

    fn of(&self, shown: Shown) -> SharedString {
        let project = untracked(|| shown.project_name());
        which_one(&project, self.number, &self.author).into()
    }

    /// The head beside the list. A fact that leads to a tab goes there `on_tab`.
    pub(super) fn head(self, host: Host, shown: Shown, on_tab: impl Fn(&'static str) + Copy + 'static) -> View {
        let of = self.of(shown);
        let age = live_age(host, self.updated_ms);
        let step = |by| shown.list().map(|open| step_button(open, by));
        let pull_actions = {
            let pick: crate::ui::RunPluginActionFn = std::rc::Rc::new(move |key, on_done| {
                let wrapped: crate::ui::PluginActionDoneFn = std::rc::Rc::new(move |outcome| {
                    on_done(outcome);
                    if outcome == crate::ui::PluginActionOutcome::Drafted {
                        shown.after_draft();
                    }
                });
                crate::desk::plugins::actions::run_by_key(
                    shown.desk(),
                    host,
                    icebow_proto::PluginActionTarget::Pull,
                    key,
                    icebow_proto::PluginActionItem::Pull { project: shown.project(), number: shown.number() },
                    Some(wrapped),
                );
            });
            crate::ui::plugin_actions_button(
                crate::ui::PluginActionsStyle::Toolbar,
                move || {
                    if shown.kind() != icebow_proto::GitHubKind::PullRequest {
                        return Vec::new();
                    }
                    crate::desk::plugins::actions::choices_for(host, icebow_proto::PluginActionTarget::Pull)
                },
                pick,
                || Placement::Bottom,
                Align::End,
                None,
                "pull-plugin-actions",
            )
        };
        let tools = view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .child(pull_actions)
            .child(step(-1))
            .child(step(1))
            .child(open_button(self.url));
        gh_detail_head(of, age, self.title.into(), tools, gh_facts(self.facts, self.labels, on_tab))
    }

    /// Its title and how it stands, above what is said of it in the Stage, whose own header tells which
    /// one it is.
    pub(super) fn in_stage(self, shown: Shown, on_tab: impl Fn(&'static str) + Copy + 'static) -> View {
        let of = self.of(shown);
        let title = SharedString::from(self.title);
        view()
            .gap_1p5()
            .child(label(move || title.clone(), Type::Title).font_weight(STRONG).number_of_lines(3).text_pretty())
            .child(label(move || of.clone(), Type::Meta).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
            .child(gh_facts(self.facts, self.labels, on_tab))
    }
}

/// Goes to the one `by` steps on in the list.
fn step_button(open: Open, by: isize) -> impl IntoElement {
    let there = computed(move || open.beside(by).is_some());
    let (glyph, action, order) = if by < 0 {
        (Icon::ChevronUp, ActionId::GitHubPrev, 70)
    } else {
        (Icon::ChevronDown, ActionId::GitHubNext, 80)
    };
    let name = move || tr(if by < 0 { "app.github_detail.previous" } else { "app.github_detail.next" });
    small_icon_button(glyph, action_tooltip(name, action))
        .disabled(move || !there.get())
        .on_press(move || {
            open.step(by);
        })
        .nav_focus_in_scope_when(0, order, false, move || there.get(), move || open.step(by))
}

fn open_button(url: String) -> Option<impl IntoElement> {
    is_safe_http_url(&url).then(|| {
        let url = stored(url);
        let go = move || drop(open_url(url.get()));
        small_icon_button(Icon::External, || tr("app.ui_github.open_on_github")).on_press(go).nav_focus_in_scope(
            0,
            90,
            false,
            move || {
                go();
                true
            },
        )
    })
}
