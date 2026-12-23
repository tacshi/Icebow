//! PR Watch session offer banner and offer-action handlers (Fix CI, Resolve conflicts, Address
//! review comments, Checks awaiting approval, and Ready to merge).

use crate::i18n::{tr, tr_args_string, tr_string};
use std::rc::Rc;

use icebow_proto::{GitHubKind, GitHubLink, PrOffer, SessionId, SessionSummary};
use nsh_core::prelude::*;

use crate::{
    host::Host,
    keybindings::{ActionId, CardHandlers, CardPriority, NavZone, current_keybindings},
    ui::{NavFocusable, Size, Variant, action_button, bindable, is_safe_http_url, offer_card},
};

use super::state::{Open, open_link};

pub(in crate::screens) fn dismiss_offer(host: Host, session: &SessionId) {
    let _ = host.dismiss_pr_offer(session);
}

/// Acts on what PR Watch offers: work it hands to the session's agent leaves the offer behind,
/// while the pull request or its checks opened to look at keep it until it is done.
pub(in crate::screens) fn act_on_offer(host: Host, open: Open, session: &SessionSummary, offer: &PrOffer) {
    let send_text = |text: String| {
        if host.send_to(&session.id, text) {
            dismiss_offer(host, &session.id);
        }
    };
    match offer {
        PrOffer::FixCi { failed, .. } => {
            let what = if failed.is_empty() {
                "Fix CI failures on this pull request.".to_owned()
            } else {
                format!("Fix the failing CI checks ({}) on this pull request.", failed.join(", "))
            };
            send_text(what);
        }
        PrOffer::ResolveConflicts { base } => send_text(format!(
            "Merge `origin/{base}` into this branch (do not force-push), resolve all merge conflicts \
             preserving intent, run the relevant tests, and push."
        )),
        PrOffer::AddressComments { count, preview } => {
            let extra = if preview.is_empty() { String::new() } else { format!(" Latest: {preview}") };
            send_text(format!(
                "Review and address the {count} new review comment(s) on this pull request, verify tests, and \
                 push.{extra}"
            ));
        }
        PrOffer::ChecksAwaitingApproval { url, .. } => {
            let fallback_url =
                session.pr_watch.as_ref().map(|w| w.url.as_str()).filter(|u| !u.is_empty()).or_else(|| {
                    session
                        .links
                        .iter()
                        .find(|l| l.kind == GitHubKind::PullRequest && !l.url.is_empty())
                        .map(|l| l.url.as_str())
                });
            let target = if !url.is_empty() { Some(url.as_str()) } else { fallback_url };
            if let Some(target) = target.filter(|u| is_safe_http_url(u)) {
                drop(open_url(target.to_owned()));
            } else {
                host.say(tr("app.github_offer.could_not_find_a_github_url_for_those_ch"));
            }
        }
        PrOffer::ReadyToMerge { pr, .. } => {
            let watch_url = session.pr_watch.as_ref().map(|w| w.url.as_str()).unwrap_or_default();
            let watch_repo = super::state::parse_github_repo_slug(watch_url);
            if let Some(link) = session.links.iter().find(|l| {
                if l.kind != GitHubKind::PullRequest || l.number != *pr {
                    return false;
                }
                let link_repo = (!l.repo.is_empty())
                    .then(|| l.repo.clone())
                    .or_else(|| super::state::parse_github_repo_slug(&l.url));
                match (link_repo.as_deref(), watch_repo.as_deref()) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    _ => true,
                }
            }) {
                open_link(host, open, link, session);
            } else {
                let url = watch_url.to_owned();
                let link = GitHubLink {
                    kind: GitHubKind::PullRequest,
                    number: *pr,
                    title: String::new(),
                    url,
                    state: String::new(),
                    repo: watch_repo.unwrap_or_default(),
                    head_sha: None,
                    draft: false,
                    ..GitHubLink::default()
                };
                open_link(host, open, &link, session);
            }
        }
        PrOffer::Unknown => {}
    }
}

#[derive(Clone, PartialEq)]
struct ShownOffer {
    offer: PrOffer,
    title: SharedString,
    detail: SharedString,
    what: SharedString,
    primary_label: SharedString,
}

fn shown_offer(pr_num: u64, offer: PrOffer) -> Option<ShownOffer> {
    let (title, detail, what, primary_label) = match &offer {
        PrOffer::FixCi { failed, .. } => (
            tr_args_string("app.github_offer.ci_failed_on_pr_pr_num", &[("pr_num", &pr_num)]),
            if failed.is_empty() { tr_string("app.screens_github.checks_failed") } else { failed.join(", ") },
            tr("app.github_offer.ask_the_agent_to_inspect_the_failing_log"),
            tr("app.github_offer.fix_ci"),
        ),
        PrOffer::AddressComments { count, preview } => (
            if *count == 1 {
                tr_args_string("app.github_offer.new_review_comment_on_pr_pr_num", &[("pr_num", &pr_num)])
            } else {
                tr_args_string(
                    "app.github_offer.count_new_review_comments_on_pr_pr_num",
                    &[("count", &count), ("pr_num", &pr_num)],
                )
            },
            if preview.is_empty() { format!("PR #{pr_num}") } else { preview.clone() },
            tr("app.github_offer.ask_the_agent_to_review_and_address_the"),
            tr("app.github_offer.address_comments"),
        ),
        PrOffer::ChecksAwaitingApproval { checks, .. } => (
            tr_args_string("app.github_offer.checks_on_pr_pr_num_await_approval", &[("pr_num", &pr_num)]),
            if checks.is_empty() { "GitHub Actions".to_owned() } else { checks.join(", ") },
            tr("app.github_offer.a_maintainer_needs_to_approve_workflow_r"),
            tr("app.github_offer.open_on_github"),
        ),
        PrOffer::ReadyToMerge { pr, head_sha } => (
            tr_args_string("app.github_offer.pr_pr_is_ready_to_merge", &[("pr", &pr)]),
            tr_args_string(
                "app.github_offer.approved_checks_passed_title",
                &[("title", &head_sha.get(..7).unwrap_or(head_sha))],
            ),
            tr("app.github_offer.review_and_confirm_merge_with_head_commi"),
            tr("app.github_offer.review_merge"),
        ),
        PrOffer::ResolveConflicts { .. } | PrOffer::Unknown => return None,
    };
    Some(ShownOffer { offer, title: title.into(), detail: detail.into(), what, primary_label })
}

pub(super) fn offer_banner_for(
    source: impl Fn() -> Option<(u64, PrOffer)> + Copy + 'static,
    on_primary: impl Fn(&PrOffer) + Copy + 'static,
    on_dismiss: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let watch_offer = computed(move || source().and_then(|(pr_num, offer)| shown_offer(pr_num, offer)));
    when(
        move || watch_offer.with(Option::is_some),
        move || {
            let active_sig = signal(false);
            let active = move || active_sig.get();
            let do_primary = Rc::new(move || {
                let Some(offer) = watch_offer.with_untracked(|w| w.as_ref().map(|w| w.offer.clone())) else {
                    return false;
                };
                on_primary(&offer);
                true
            });
            let do_dismiss = Rc::new(move || {
                on_dismiss();
                true
            });
            let handlers = CardHandlers {
                primary: Some(do_primary.clone()),
                reject: Some(do_dismiss.clone()),
                choices: vec![do_primary.clone()],
                ..CardHandlers::default()
            };
            let title = move || watch_offer.with(|w| w.as_ref().map(|w| w.title.clone()).unwrap_or_default());
            let detail = move || watch_offer.with(|w| w.as_ref().map(|w| w.detail.clone()).unwrap_or_default());
            let what = move || watch_offer.with(|w| w.as_ref().map(|w| w.what.clone()).unwrap_or_default());
            let primary_label =
                move || watch_offer.with(|w| w.as_ref().map(|w| w.primary_label.clone())).unwrap_or_default();
            let do_primary_nav = do_primary.clone();
            let primary_btn = bindable(
                ActionId::CardPrimary,
                action_button(Variant::Primary, Size::Sm, primary_label, ActionId::CardPrimary, active)
                    .on_press(move || {
                        let _ = do_primary();
                    })
                    .nav_focus_ring_scoped_when(NavZone::Session, 10, 20, false, || true, move || do_primary_nav()),
            );
            if let Some(kb) = current_keybindings() {
                let card_id = kb.register_card(CardPriority::Offer, handlers);
                effect(move || active_sig.set(kb.is_active_card(card_id)));
            }
            offer_card(title, detail, what, primary_btn, move || {
                let _ = do_dismiss();
            })
            .test_id("pr-watch-offer")
        },
    )
}

pub(in crate::screens) fn offer_banner(
    host: Host,
    gh: Open,
    of: impl Fn() -> SessionSummary + Copy + 'static,
) -> impl IntoElement {
    offer_banner_for(
        move || {
            let session = of();
            let watch = session.pr_watch.as_ref()?;
            Some((watch.number, watch.pending_offer.clone()?))
        },
        move |offer| {
            let session = untracked(of);
            act_on_offer(host, gh, &session, offer);
        },
        move || {
            let session = untracked(of);
            dismiss_offer(host, &session.id);
        },
    )
}
