//! PR Watch session offer banner and offer-action handlers (Fix CI, Resolve conflicts, Address
//! review comments, Checks awaiting approval, and Ready to merge).

use std::rc::Rc;

use alton_proto::{GitHubKind, GitHubLink, PrOffer, SessionId, SessionSummary};
use nsh_core::prelude::*;

use crate::{
    host::Host,
    keybindings::{ActionId, CardHandlers, CardPriority, current_keybindings},
    ui::{Size, Variant, action_button, bindable, is_safe_http_url, offer_card},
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
                host.say("Could not find a GitHub URL for those checks.");
            }
        }
        PrOffer::ReadyToMerge { pr, .. } => {
            if let Some(link) = session.links.iter().find(|l| l.kind == GitHubKind::PullRequest && l.number == *pr) {
                open_link(host, open, link, &session.projects);
            } else {
                let url = session.pr_watch.as_ref().map(|w| w.url.clone()).unwrap_or_default();
                let link = GitHubLink {
                    kind: GitHubKind::PullRequest,
                    number: *pr,
                    title: String::new(),
                    url,
                    state: String::new(),
                    repo: String::new(),
                    head_sha: None,
                    draft: false,
                };
                open_link(host, open, &link, &session.projects);
            }
        }
        PrOffer::Unknown => {}
    }
}

pub(in crate::screens) fn offer_banner(
    host: Host,
    gh: Open,
    of: impl Fn() -> SessionSummary + Copy + 'static,
) -> impl IntoElement {
    let watch_offer = computed(move || {
        let session = of();
        let watch = session.pr_watch.as_ref()?;
        let offer = watch.pending_offer.clone().filter(|offer| !matches!(offer, PrOffer::ResolveConflicts { .. }))?;
        Some((watch.number, offer))
    });
    when(
        move || watch_offer.with(Option::is_some),
        move || {
            dynamic(move || {
                let Some((pr_num, offer)) = watch_offer.get() else { return view().into_element() };
                let (title, detail, what, primary_label) = match &offer {
                    PrOffer::FixCi { failed, .. } => (
                        format!("CI failed on PR #{pr_num}"),
                        if failed.is_empty() { "Checks failed".to_owned() } else { failed.join(", ") },
                        "Ask the agent to inspect the failing logs, fix the issue, and push.".to_owned(),
                        "Fix CI",
                    ),
                    PrOffer::AddressComments { count, preview } => (
                        if *count == 1 {
                            format!("New review comment on PR #{pr_num}")
                        } else {
                            format!("{count} new review comments on PR #{pr_num}")
                        },
                        if preview.is_empty() { format!("PR #{pr_num}") } else { preview.clone() },
                        "Ask the agent to review and address the new feedback.".to_owned(),
                        "Address comments",
                    ),
                    PrOffer::ChecksAwaitingApproval { checks, .. } => (
                        format!("Checks on PR #{pr_num} await approval"),
                        if checks.is_empty() { "GitHub Actions".to_owned() } else { checks.join(", ") },
                        "A maintainer needs to approve workflow runs on GitHub.".to_owned(),
                        "Open on GitHub",
                    ),
                    PrOffer::ReadyToMerge { pr, head_sha } => (
                        format!("PR #{pr} is ready to merge"),
                        format!("Approved \u{b7} checks passed \u{b7} {}", head_sha.get(..7).unwrap_or(head_sha)),
                        "Review and confirm merge with head-commit safety check.".to_owned(),
                        "Review & Merge",
                    ),
                    PrOffer::ResolveConflicts { .. } | PrOffer::Unknown => return view().into_element(),
                };
                let active_sig = signal(false);
                let active = move || active_sig.get();
                let act_offer = offer.clone();
                let do_primary = Rc::new(move || {
                    let session = untracked(of);
                    act_on_offer(host, gh, &session, &act_offer);
                    true
                });
                let do_dismiss = Rc::new(move || {
                    let session = untracked(of);
                    dismiss_offer(host, &session.id);
                    true
                });
                let handlers = CardHandlers {
                    primary: Some(do_primary.clone()),
                    reject: Some(do_dismiss.clone()),
                    choices: vec![do_primary.clone()],
                    ..CardHandlers::default()
                };
                let primary_btn = bindable(
                    ActionId::CardPrimary,
                    action_button(Variant::Primary, Size::Sm, primary_label, ActionId::CardPrimary, active).on_press(
                        move || {
                            let _ = do_primary();
                        },
                    ),
                );
                if let Some(kb) = current_keybindings() {
                    let card_id = kb.register_card(CardPriority::Offer, handlers);
                    effect(move || active_sig.set(kb.is_active_card(card_id)));
                }
                offer_card(title, detail, what, primary_btn, move || {
                    let _ = do_dismiss();
                })
                .test_id("pr-watch-offer")
                .into_element()
            })
        },
    )
}
