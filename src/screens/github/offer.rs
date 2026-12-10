//! PR Watch session offer banner and offer-action handlers (Fix CI, Resolve conflicts, Address
//! review comments, Checks awaiting approval, Ready to merge, and offered `@role` diagnostics).

use std::rc::Rc;

use alton_proto::{
    Call, GitHubKind, GitHubLink, InvokeRole, PrOffer, RoleHookEvent, RoleHookMode, RoleOffer, SessionId,
    SessionSummary,
};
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

pub(super) fn offered_ci_roles(session: &SessionSummary, roles: &[RoleOffer]) -> Vec<RoleOffer> {
    if session.role.is_some() || session.role_hooks_muted {
        return Vec::new();
    }
    roles
        .iter()
        .filter(|role| {
            role.hooks.iter().any(|hook| hook.event == RoleHookEvent::OnCiFail && hook.mode == RoleHookMode::Offer)
        })
        .cloned()
        .collect()
}

pub(super) fn ci_role_button_label(handle: &str) -> String {
    if handle == "debugger" { "Diagnose with @debugger".to_owned() } else { format!("Run @{handle}") }
}

pub(super) fn ci_role_prompt(role: &RoleOffer, pr_num: u64, failed: &[String], url: &str) -> String {
    let asked = role.default_ask.trim();
    let asked = if asked.is_empty() { "Diagnose the failing CI check and identify the root cause." } else { asked };
    let mut out = format!("{asked}\n\nPR #{pr_num}");
    if !url.is_empty() {
        out.push_str(&format!(" ({url})"));
    }
    if !failed.is_empty() {
        out.push_str(&format!("\nFailed checks: {}", failed.join(", ")));
    }
    out.push_str("\nUse `read_ci_logs` to inspect the failing check logs.");
    out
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
        let roles =
            if matches!(offer, PrOffer::FixCi { .. }) { offered_ci_roles(&session, &host.roles()) } else { Vec::new() };
        Some((watch.number, offer, roles))
    });
    when(
        move || watch_offer.with(Option::is_some),
        move || {
            dynamic(move || {
                let Some((pr_num, offer, ci_roles)) = watch_offer.get() else { return view().into_element() };
                let (title, detail, what, primary_label) = match &offer {
                    PrOffer::FixCi { failed, .. } => (
                        format!("CI failed on PR #{pr_num}"),
                        if failed.is_empty() { "Checks failed".to_owned() } else { failed.join(", ") },
                        if ci_roles.is_empty() {
                            "Ask the agent to inspect the failing logs, fix the issue, and push.".to_owned()
                        } else {
                            "Ask the agent to fix and push, or run a sidecar diagnosis first.".to_owned()
                        },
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
                let mut handlers = CardHandlers {
                    primary: Some(do_primary.clone()),
                    choices: vec![do_primary.clone()],
                    ..CardHandlers::default()
                };
                let mut buttons: Vec<AnyElement> = vec![bindable(
                    ActionId::CardPrimary,
                    action_button(Variant::Primary, Size::Sm, primary_label, ActionId::CardPrimary, active).on_press(
                        move || {
                            let _ = do_primary();
                        },
                    ),
                )];
                if let PrOffer::FixCi { failed, url } = &offer {
                    for (idx, role) in ci_roles.into_iter().enumerate() {
                        let label = ci_role_button_label(&role.handle);
                        let test_id = format!("pr-watch-offer-role-{}", role.handle);
                        let handle = role.handle.clone();
                        let prompt = ci_role_prompt(&role, pr_num, failed, url);
                        let slot = if idx == 0 {
                            ActionId::CardSecondary
                        } else {
                            ActionId::card_choice(idx + 1).unwrap_or(ActionId::CardSecondary)
                        };
                        let do_role = Rc::new(move || {
                            let session = untracked(of);
                            host.command(Call::InvokeRole(InvokeRole {
                                session: Some(session.id),
                                role: handle.clone(),
                                text: prompt.clone(),
                                ..InvokeRole::default()
                            }));
                            true
                        });
                        handlers.choices.push(do_role.clone());
                        if idx == 0 {
                            handlers.secondary = Some(do_role.clone());
                        }
                        buttons.push(bindable(
                            slot,
                            action_button(Variant::Default, Size::Sm, label, slot, active).test_id(&test_id).on_press(
                                move || {
                                    let _ = do_role();
                                },
                            ),
                        ));
                    }
                }
                let do_dismiss = Rc::new(move || {
                    let session = untracked(of);
                    dismiss_offer(host, &session.id);
                    true
                });
                handlers.reject = Some(do_dismiss.clone());
                if let Some(kb) = current_keybindings() {
                    let card_id = kb.register_card(CardPriority::Offer, handlers);
                    effect(move || active_sig.set(kb.is_active_card(card_id)));
                }
                offer_card(title, detail, what, buttons, move || {
                    let _ = do_dismiss();
                })
                .test_id("pr-watch-offer")
                .into_element()
            })
        },
    )
}
