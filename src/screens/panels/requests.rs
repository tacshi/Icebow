//! What a session's agent asks the person, as cards in the session: leave to do something, a plan
//! to read and approve, or questions to answer; and which answer each offers first.

use crate::i18n::{Tr, tr_args};
use crate::i18n::{said, said_changes, tr, tr_args_string, tr_string};
use std::rc::Rc;

use icebow_proto::{Choice, ChoiceKind, ErrandOffer, Request, SETTINGS_REQUEST, SessionId};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    keybindings::{
        ActionId, CardHandlers, CardPriority, NavHandlers, NavMode, NavPriority, NavZone, current_focus_scope,
        current_keybindings,
    },
    ui::{
        Answers, ErrandSelection, NavFocusable, Size, Variant, action_button, asking_card, bindable, button,
        errand_request_body, plan_tile_bound, questions_form, request_card,
    },
};

/// Assigns a semantic [`ActionId`] slot to each choice button in a request card.
fn choice_action_slot(offered: &Choice, leads: Option<&str>, index: usize, has_secondary_before: bool) -> ActionId {
    match offered.kind {
        ChoiceKind::RejectOnce => ActionId::CardReject,
        ChoiceKind::RejectAlways => ActionId::CardRejectAlways,
        _ if leads == Some(offered.id.as_str()) => ActionId::CardPrimary,
        ChoiceKind::AllowAlways if !has_secondary_before => ActionId::CardSecondary,
        _ if !has_secondary_before && leads.is_some() => ActionId::CardSecondary,
        _ => ActionId::card_choice(index).unwrap_or(ActionId::CardSecondary),
    }
}

fn register_card_and_active(priority: CardPriority, handlers: CardHandlers) -> impl Fn() -> bool + Copy + 'static {
    let kb = current_keybindings();
    let card_id = kb.map(|kb| kb.register_card(priority, handlers));
    move || match (kb, card_id) {
        (Some(kb), Some(id)) => kb.is_active_card(id),
        _ => false,
    }
}

/// The answer a request offers first: its first choice that lets the agent go on, as the host puts
/// the choices in the order to offer them.
pub(in crate::screens) fn lead(request: &Request) -> Option<&Choice> {
    request.choices.iter().find(|choice| matches!(choice.kind, ChoiceKind::AllowOnce | ChoiceKind::AllowAlways))
}

/// What the session's agent asks: a plan to read and approve, questions to answer, or leave to do
/// something.
pub(in crate::screens) fn asks(
    desk: Desk,
    host: Host,
    session: SessionId,
    request: Request,
    place: SharedString,
) -> AnyElement {
    if !request.questions.is_empty() {
        return questions(host, session, request, place).into_element();
    }
    if request.plan.is_some() {
        return planned(desk, host, session, request, place).into_element();
    }
    if let Some(offer) = request.errand.clone() {
        return errand_allows(host, session, request, offer, place).into_element();
    }
    allows(desk, host, session, request, place).into_element()
}

/// Builds both the plan buttons and their semantic [`CardHandlers`] so Plan cards and the Right
/// Stage Plan Review surface share identical slot bindings.
pub(in crate::screens) fn plan_buttons_bound(
    host: Host,
    session: &SessionId,
    request: &Request,
    saying: impl Fn() -> bool + Copy + 'static,
    on_revise: Option<Rc<dyn Fn()>>,
    then: impl Fn() + Copy + 'static,
    active: impl Fn() -> bool + Copy + 'static,
) -> (Vec<AnyElement>, CardHandlers) {
    let leads = lead(request).map(|lead| lead.id.clone());
    let (session, asked) = (stored(session.clone()), stored(request.id.clone()));
    let answering = move || host.is_answering_request(&session.get(), &asked.get());
    let mut handlers = CardHandlers::default();
    if let Some(revise) = on_revise.clone() {
        handlers.primary = Some(Rc::new(move || {
            if untracked(saying) {
                revise();
                true
            } else {
                false
            }
        }));
    }
    let mut secondary_assigned = false;
    let mut buttons = Vec::with_capacity(request.choices.len());
    for (idx, offered) in request.choices.iter().enumerate() {
        let (chosen, name) = (stored(offered.id.clone()), stored(SharedString::from(offered.name.trim().to_owned())));
        let slot = choice_action_slot(offered, leads.as_deref(), idx, secondary_assigned);
        if slot == ActionId::CardSecondary {
            secondary_assigned = true;
        }
        let invoke = Rc::new(move || {
            if !host.choose(&session.get(), &asked.get(), &chosen.get()) {
                return false;
            }
            then();
            true
        });
        let quiet = move || !saying();
        let is_reject = matches!(offered.kind, ChoiceKind::RejectOnce | ChoiceKind::RejectAlways);
        let invoke_guarded: Rc<dyn Fn() -> bool> = if is_reject {
            let invoke = invoke.clone();
            Rc::new(move || if untracked(quiet) { invoke() } else { false })
        } else {
            invoke.clone()
        };
        handlers.choices.push(invoke_guarded.clone());
        match slot {
            ActionId::CardPrimary => {
                let prev = handlers.primary.take();
                let next = invoke_guarded.clone();
                handlers.primary =
                    Some(Rc::new(move || if prev.as_ref().is_some_and(|p| p()) { true } else { next() }));
            }
            ActionId::CardSecondary if handlers.secondary.is_none() => handlers.secondary = Some(invoke_guarded),
            ActionId::CardReject if handlers.reject.is_none() => handlers.reject = Some(invoke_guarded),
            ActionId::CardRejectAlways if handlers.reject_always.is_none() => {
                handlers.reject_always = Some(invoke_guarded);
            }
            _ => {}
        }

        let in_stage = current_focus_scope().is_some_and(|s| s.zone == NavZone::Stage);
        let order = (20 + idx * 10).min(u16::MAX as usize) as u16;
        let shown = move |variant: Variant| {
            let do_pick = move || {
                if host.choose(&session.get(), &asked.get(), &chosen.get()) {
                    then();
                }
            };
            let btn = action_button(variant, Size::Sm, name.get(), slot, active).disabled(answering).on_press(do_pick);
            let zone = if in_stage { NavZone::Stage } else { NavZone::Session };
            let row = if in_stage { 3 } else { 10 };
            let btn = if variant == Variant::Primary {
                btn.nav_focus_ring_scoped_when(
                    zone,
                    row,
                    order,
                    in_stage,
                    move || !answering(),
                    move || {
                        do_pick();
                        true
                    },
                )
            } else {
                btn.nav_focus_scoped_when(
                    zone,
                    row,
                    order,
                    false,
                    move || !answering(),
                    move || {
                        do_pick();
                        true
                    },
                )
            };
            bindable(slot, btn)
        };
        let el = match offered.kind {
            ChoiceKind::RejectOnce | ChoiceKind::RejectAlways => {
                when(quiet, move || shown(Variant::Danger)).into_element()
            }
            _ if leads.as_deref() == Some(offered.id.as_str()) => {
                when(quiet, move || shown(Variant::Primary)).otherwise(move || shown(Variant::Default)).into_element()
            }
            _ => shown(Variant::Default).into_element(),
        };
        buttons.push(el);
    }
    (buttons, handlers)
}

/// The plan the agent asks to carry out: its name and how it begins, which open it whole, and the
/// agent's answers to it. What is said in the line meanwhile sends it back to planning with that.
fn planned(desk: Desk, host: Host, session: SessionId, request: Request, place: SharedString) -> impl IntoElement {
    let plan = stored(SharedString::from(request.plan.clone().unwrap_or_default()));
    let open = stored(session.clone());
    let open_plan = Rc::new(move || desk.stage().open_plan_in_stage(host, &open.get()));
    let active_sig = signal(false);
    let active = move || active_sig.get();
    let (choices, mut handlers) = plan_buttons_bound(host, &session, &request, || false, None, || {}, active);
    let open_for_inspect = open_plan.clone();
    handlers.inspect = Some(Rc::new(move || {
        open_for_inspect();
        true
    }));
    let is_active = register_card_and_active(CardPriority::Request, handlers);
    effect(move || active_sig.set(is_active()));
    let tile = plan_tile_bound(move || plan.get(), active, move || open_plan());
    let means = vec![tr("app.panels_requests.or_say_below")];
    asking_card(said(&request.title), tile, place, choices, means)
}

/// What the agent asks the person to answer: each question, its options to pick and room for the
/// person's own words, stepping with Next through multi-question cards and Answer on the last, or
/// Skip.
fn questions(host: Host, session: SessionId, request: Request, place: SharedString) -> impl IntoElement {
    let answers = Answers::to(&request.questions, host.written_for(&session, &request));
    let active_sig = signal(false);
    let active = move || active_sig.get();
    let (form, nav) = questions_form(&request.questions, answers, &request.title, active);
    let (to, asked) = (stored(session.clone()), stored(request.id.clone()));
    let answering = move || host.is_answering_request(&to.get(), &asked.get());
    let primary = Rc::new(move || {
        if !untracked(|| nav.is_last()) {
            if !untracked(|| nav.current_answered()) {
                return false;
            }
            return nav.next_page();
        }
        if !untracked(|| answers.given()) {
            return false;
        }
        host.reply(&to.get(), &asked.get(), answers.all())
    });
    let primary_btn = primary.clone();
    let primary_nav = primary.clone();
    let primary_label =
        move || tr(if nav.is_last() { "app.panels_requests.answer" } else { "app.panels_requests.next" });
    let primary_disabled =
        move || answering() || if nav.is_last() { !answers.given() } else { !nav.current_answered() };
    let answer = bindable(
        ActionId::CardPrimary,
        action_button(Variant::Primary, Size::Sm, primary_label, ActionId::CardPrimary, active)
            .disabled(primary_disabled)
            .on_press(move || {
                let _ = primary_btn();
            })
            .nav_focus_ring_scoped_when(
                NavZone::Session,
                10,
                50,
                false,
                move || !primary_disabled(),
                move || primary_nav(),
            ),
    );
    let mut reject_handler: Option<Rc<dyn Fn() -> bool>> = None;
    let skips: Vec<AnyElement> = request
        .choices
        .iter()
        .enumerate()
        .map(|(idx, skip)| {
            let (chosen, name) = (stored(skip.id.clone()), said(&skip.name));
            let slot = if idx == 0 { ActionId::CardReject } else { ActionId::CardSecondary };
            let press = Rc::new(move || host.choose(&to.get(), &asked.get(), &chosen.get()));
            if idx == 0 {
                reject_handler = Some(press.clone());
            }
            let press_nav = press.clone();
            bindable(
                slot,
                action_button(Variant::Default, Size::Sm, name, slot, active)
                    .disabled(answering)
                    .on_press(move || {
                        let _ = press();
                    })
                    .nav_focus_scoped_when(
                        NavZone::Session,
                        10,
                        (60 + idx * 10).min(u16::MAX as usize) as u16,
                        false,
                        move || !answering(),
                        move || press_nav(),
                    ),
            )
        })
        .collect();
    let option_choices: Vec<Rc<dyn Fn() -> bool>> =
        (0..5).map(|idx| Rc::new(move || nav.toggle_option(idx)) as Rc<dyn Fn() -> bool>).collect();
    let primary_for_hold = primary.clone();
    // A question alone has no others to turn to, and leaves the buttons for it to the session.
    let several = request.questions.len() > 1;
    let handlers = CardHandlers {
        primary: Some(primary),
        reject: reject_handler,
        choices: option_choices,
        prev_page: several.then(|| Rc::new(move || nav.prev_page()) as Rc<dyn Fn() -> bool>),
        next_page: several.then(|| Rc::new(move || nav.next_page()) as Rc<dyn Fn() -> bool>),
        skip: Some(Rc::new(move || nav.skip())),
        ..CardHandlers::default()
    };
    let is_active = register_card_and_active(CardPriority::Request, handlers);
    effect(move || active_sig.set(is_active()));
    if let Some(kb) = current_keybindings() {
        kb.nav().register_nav(
            NavPriority::Surface,
            move || is_active() && kb.nav().mode() == NavMode::Session,
            NavHandlers {
                up: Some(Rc::new(move || nav.step_option(-1))),
                down: Some(Rc::new(move || nav.step_option(1))),
                ok: Some(Rc::new(move || nav.activate_focused_option())),
                hold_ok: Some(Rc::new(move || primary_for_hold())),
                ..NavHandlers::default()
            },
        );
    }
    let choices: Vec<AnyElement> = std::iter::once(answer).chain(skips).collect();
    asking_card(said(&request.title), form, place, choices, Vec::new())
}

/// Errand approval card with interactive provider/model/effort spec strip and one-tap inline override.
fn errand_allows(
    host: Host,
    session: SessionId,
    request: Request,
    offer: ErrandOffer,
    place: SharedString,
) -> impl IntoElement {
    let selection = ErrandSelection::new(offer.clone());
    let leads = lead(&request).map(|lead| lead.id.clone());
    let named = named(&request.choices);
    let means = named.iter().filter_map(|(_, means)| means.clone()).collect();
    let title = if offer.folders.is_empty() {
        if offer.here {
            tr("app.panels_requests.start_a_session")
        } else {
            tr_args("app.panels_requests.start_a_session_on_where", &[("where", &offer.computer)])
        }
    } else {
        let joined = offer.folders.join(", ");
        if offer.here {
            tr_args("app.panels_requests.start_a_session_in_joined", &[("joined", &joined)])
        } else {
            tr_args(
                "app.panels_requests.start_a_session_in_joined_on_where",
                &[("joined", &joined), ("where", &offer.computer)],
            )
        }
    };
    let (session_s, asked_s) = (stored(session.clone()), stored(request.id.clone()));
    let answering = move || host.is_answering_request(&session_s.get(), &asked_s.get());
    let active_sig = signal(false);
    let active = move || active_sig.get();
    let mut handlers = CardHandlers::default();
    let mut secondary_assigned = false;
    let choices: Vec<AnyElement> = request
        .choices
        .iter()
        .zip(named)
        .enumerate()
        .map(|(idx, (offered, (name, _)))| {
            let is_lead = leads.as_deref() == Some(offered.id.as_str());
            let variant = match offered.kind {
                ChoiceKind::RejectOnce | ChoiceKind::RejectAlways => Variant::Danger,
                _ if is_lead => Variant::Primary,
                _ => Variant::Default,
            };
            let slot = choice_action_slot(offered, leads.as_deref(), idx, secondary_assigned);
            if slot == ActionId::CardSecondary {
                secondary_assigned = true;
            }
            let is_allow = matches!(offered.kind, ChoiceKind::AllowOnce | ChoiceKind::AllowAlways);
            let (session, asked, chosen) = (session.clone(), request.id.clone(), offered.id.clone());
            let invoke = Rc::new(move || {
                if is_allow && let Some((override_agent, override_chosen)) = selection.override_payload() {
                    host.choose_with_override(&session, &asked, &chosen, override_agent, override_chosen)
                } else {
                    host.choose(&session, &asked, &chosen)
                }
            });
            handlers.choices.push(invoke.clone());
            match slot {
                ActionId::CardPrimary if handlers.primary.is_none() => handlers.primary = Some(invoke.clone()),
                ActionId::CardSecondary if handlers.secondary.is_none() => handlers.secondary = Some(invoke.clone()),
                ActionId::CardReject if handlers.reject.is_none() => handlers.reject = Some(invoke.clone()),
                ActionId::CardRejectAlways if handlers.reject_always.is_none() => {
                    handlers.reject_always = Some(invoke.clone());
                }
                _ => {}
            }
            let fallback = stored(name.clone());
            let btn = if is_lead {
                action_button(variant, Size::Sm, move || selection.primary_label(&fallback.get()), slot, active)
            } else {
                action_button(variant, Size::Sm, name, slot, active)
            };
            let invoke_nav = invoke.clone();
            let order = (20 + idx * 10).min(u16::MAX as usize) as u16;
            let btn = btn.disabled(answering).on_press(move || {
                let _ = invoke();
            });
            let btn = if variant == Variant::Primary {
                btn.nav_focus_ring_scoped_when(
                    NavZone::Session,
                    10,
                    order,
                    false,
                    move || !answering(),
                    move || invoke_nav(),
                )
            } else {
                btn.nav_focus_scoped_when(
                    NavZone::Session,
                    10,
                    order,
                    false,
                    move || !answering(),
                    move || invoke_nav(),
                )
            };
            bindable(slot, btn)
        })
        .collect();
    let is_active = register_card_and_active(CardPriority::Request, handlers);
    effect(move || active_sig.set(is_active()));
    let body = errand_request_body(selection, SharedString::from(request.what.unwrap_or_default()), request.details);
    asking_card(title, body, place, choices, means)
}

/// Leave to do something: what it is, and the agent's answers, each "always" short on its button
/// and said whole under them.
fn allows(desk: Desk, host: Host, session: SessionId, request: Request, place: SharedString) -> impl IntoElement {
    let (session_s, asked_s) = (stored(session.clone()), stored(request.id.clone()));
    let answering = move || host.is_answering_request(&session_s.get(), &asked_s.get());
    let leads = lead(&request).map(|lead| lead.id.clone());
    let named = named(&request.choices);
    let means = named.iter().filter_map(|(_, means)| means.clone()).collect();
    let active_sig = signal(false);
    let active = move || active_sig.get();
    let mut handlers = CardHandlers::default();
    let mut secondary_assigned = false;
    let mut choices: Vec<AnyElement> = Vec::with_capacity(request.choices.len() + usize::from(request.url.is_some()));
    if let Some(url) =
        request.url.as_deref().map(str::trim).filter(|u| u.starts_with("https://") || u.starts_with("http://"))
    {
        let open_btn_url = url.to_owned();
        let open_nav_url = url.to_owned();
        let open_btn = button(Variant::Default, Size::Sm, Tr("app.panels_requests.open_in_browser"))
            .on_press(move || drop(open_url(open_btn_url.clone())))
            .nav_focus_scoped(NavZone::Session, 10, 10, false, move || {
                drop(open_url(open_nav_url.clone()));
                true
            });
        choices.push(open_btn.into_element());
    }
    if request.asks_to_unlock() {
        // A computer elsewhere is unlocked where its screen shows.
        let shows = move || host.elsewhere() && host.shows_screen();
        let unlock = move || {
            let opens = untracked(|| shows() && !answering());
            if opens {
                crate::screens::looking::look_at(desk, host);
            }
            opens
        };
        handlers.primary = Some(Rc::new(unlock));
        let press = move || {
            let words = Tr("app.panels_requests.unlock");
            let btn = action_button(Variant::Primary, Size::Sm, words, ActionId::CardPrimary, active)
                .test_id(&format!("request-{}", asked_s.get()))
                .disabled(answering)
                .on_press(move || _ = unlock())
                .nav_focus_ring_scoped_when(NavZone::Session, 10, 10, false, move || !answering(), unlock);
            bindable(ActionId::CardPrimary, btn)
        };
        choices.push(when(shows, press).into_element());
    }
    choices.extend(request.choices.iter().zip(named).enumerate().map(|(idx, (offered, (name, _)))| {
        let variant = match offered.kind {
            ChoiceKind::RejectOnce | ChoiceKind::RejectAlways => Variant::Danger,
            _ if leads.as_deref() == Some(offered.id.as_str()) => Variant::Primary,
            _ => Variant::Default,
        };
        let slot = choice_action_slot(offered, leads.as_deref(), idx, secondary_assigned);
        if slot == ActionId::CardSecondary {
            secondary_assigned = true;
        }
        let (session, asked, chosen) = (session.clone(), request.id.clone(), offered.id.clone());
        let invoke = Rc::new(move || host.choose(&session, &asked, &chosen));
        handlers.choices.push(invoke.clone());
        match slot {
            ActionId::CardPrimary if handlers.primary.is_none() => handlers.primary = Some(invoke.clone()),
            ActionId::CardSecondary if handlers.secondary.is_none() => handlers.secondary = Some(invoke.clone()),
            ActionId::CardReject if handlers.reject.is_none() => handlers.reject = Some(invoke.clone()),
            ActionId::CardRejectAlways if handlers.reject_always.is_none() => {
                handlers.reject_always = Some(invoke.clone());
            }
            _ => {}
        }
        let invoke_nav = invoke.clone();
        let order = (20 + idx * 10).min(u16::MAX as usize) as u16;
        let btn = action_button(variant, Size::Sm, name, slot, active).disabled(answering).on_press(move || {
            let _ = invoke();
        });
        let btn = if variant == Variant::Primary {
            btn.nav_focus_ring_scoped_when(
                NavZone::Session,
                10,
                order,
                false,
                move || !answering(),
                move || invoke_nav(),
            )
        } else {
            btn.nav_focus_scoped_when(NavZone::Session, 10, order, false, move || !answering(), move || invoke_nav())
        };
        bindable(slot, btn).into_element()
    }));
    let is_active = register_card_and_active(CardPriority::Request, handlers);
    effect(move || active_sig.set(is_active()));
    let what = request.what.unwrap_or_default();
    let of_settings = request.id.starts_with(SETTINGS_REQUEST);
    let mut details = request.details;
    for detail in details.iter_mut().filter(|_| of_settings) {
        detail.label = said(&detail.label).to_string();
    }
    request_card(
        said(&request.title),
        if of_settings { said_changes(&what) } else { what.into() },
        details,
        place,
        choices,
        means,
    )
}

const SHORT: usize = 16;

fn named(choices: &[Choice]) -> Vec<(SharedString, Option<SharedString>)> {
    let short = |name: &str| name.chars().count() <= SHORT;
    let named: Vec<(String, Option<String>)> = choices
        .iter()
        .map(|offered| {
            let name = offered.name.trim();
            let never = match offered.kind {
                ChoiceKind::AllowAlways => false,
                ChoiceKind::RejectAlways => true,
                _ => return (name.to_owned(), None),
            };
            if short(name) {
                return (name.to_owned(), None);
            }
            let further = choices.iter().map(|other| other.name.trim()).find_map(|plain| {
                let more =
                    name.strip_prefix(plain).filter(|_| !plain.is_empty() && short(plain))?.strip_prefix(", ")?;
                Some((plain, more.strip_prefix("and ").unwrap_or(more)))
            });
            match further {
                Some((plain, more)) => (
                    tr_args_string("app.panels_requests.choice_always", &[("choice", &said(plain))]),
                    Some(more.to_owned()),
                ),
                None if never => (tr_string("app.panels_requests.never_allow"), Some(name.to_owned())),
                None => (tr_string("app.panels_requests.always_allow"), Some(name.to_owned())),
            }
        })
        .collect();
    named
        .iter()
        .zip(choices)
        .map(|((button, means), offered)| {
            let alone = named.iter().filter(|(other, _)| other == button).count() == 1;
            match means {
                Some(means) if alone => {
                    let button = said(button);
                    let means = format!("{button}: {}", said(means));
                    (button, Some(means.into()))
                }
                _ => (said(offered.name.trim()), None),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_to_unlock_a_computer_elsewhere_opens_its_screen() {
        use icebow_client::Update;
        use icebow_proto::UNLOCK_REQUEST;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn UnlockBench() -> impl IntoElement {
            let root = std::env::temp_dir().join(format!("icebow-asks-unlock-{}", std::process::id()));
            let homes = ["here", "studio"].map(|name| root.join(name));
            for home in &homes {
                let _ = std::fs::create_dir_all(home);
            }
            let desk = Desk::test_with_homes(&homes);
            let hosts = untracked(|| desk.hosts());
            let studio = hosts[1];
            for host in &hosts {
                host.hear_for_test(Update::ShowsScreen(true));
            }
            cleanup(move || {
                for host in untracked(|| desk.hosts()) {
                    host.end();
                }
                let _ = std::fs::remove_dir_all(&root);
            });
            let card = move |host: Host, name: &str| {
                let request = Request {
                    id: format!("{UNLOCK_REQUEST}{name}"),
                    title: "Unlock Studio to go on".into(),
                    what: Some("The app is checked on the screen.".into()),
                    choices: vec![offered("Not now", ChoiceKind::RejectOnce)],
                    plan: None,
                    questions: Vec::new(),
                    details: Vec::new(),
                    errand: None,
                    url: None,
                };
                asks(desk, host, SessionId("w1".into()), request, "".into())
            };
            crate::app_window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .child(view().test_id("card-here").child(card(hosts[0], "here")))
                    .child(view().test_id("card-studio").child(card(studio, "studio")))
                    .child(when(move || studio.looking().is_some(), || text("Looking at Studio")))
            })
        }

        let mut app = Headless::start(EngineConfig::new(Root::of::<UnlockBench>())).unwrap();
        // The computer the person sits at is unlocked at itself, so only the other card has the button.
        app.wait_for("id:request-unlock-studio").unwrap();
        assert!(app.screen().layout("id:request-unlock-here").unwrap().is_none());
        app.press("id:request-unlock-studio").unwrap();
        app.wait_for("text:Looking at Studio").unwrap();
    }

    fn offered(name: &str, kind: ChoiceKind) -> Choice {
        Choice { id: name.into(), name: name.into(), kind }
    }

    fn names(choices: &[Choice]) -> Vec<(String, Option<String>)> {
        named(choices)
            .into_iter()
            .map(|(button, means)| (button.to_string(), means.map(|means| means.to_string())))
            .collect()
    }

    #[test]
    fn the_answer_offered_first_is_the_first_that_lets_the_agent_go_on() {
        let asked = |choices: Vec<Choice>| Request {
            id: "r1".into(),
            title: "It has a plan for you to approve.".into(),
            what: None,
            choices,
            plan: Some("# Fix the tides".into()),
            questions: Vec::new(),
            details: Vec::new(),
            errand: None,
            url: None,
        };
        let plan = asked(vec![
            offered("No, keep planning", ChoiceKind::RejectOnce),
            offered("Yes, and use auto mode", ChoiceKind::AllowAlways),
            offered("Yes, manually approve edits", ChoiceKind::AllowOnce),
        ]);
        assert_eq!(lead(&plan).map(|lead| lead.name.as_str()), Some("Yes, and use auto mode"));
        assert_eq!(lead(&asked(vec![offered("Skip", ChoiceKind::RejectOnce)])), None);
    }

    #[test]
    fn a_choice_for_more_than_this_once_is_short_on_its_button_and_whole_under_it() {
        let claude = [
            offered("Yes", ChoiceKind::AllowOnce),
            offered("Yes, and allow access to tide-tables/ and similar commands", ChoiceKind::AllowAlways),
            offered("No", ChoiceKind::RejectOnce),
        ];
        let always = "Yes, always: allow access to tide-tables/ and similar commands";
        assert_eq!(
            names(&claude),
            [("Yes".into(), None), ("Yes, always".into(), Some(always.into())), ("No".into(), None)]
        );
        let alone = [offered("Allow every edit for the rest of this host", ChoiceKind::AllowAlways)];
        let whole = "Always allow: Allow every edit for the rest of this host";
        assert_eq!(names(&alone), [("Always allow".into(), Some(whole.into()))]);
        let lets = "let it run gh api and head commands without asking, for the rest of this session";
        let antigravity = [
            offered("Allow", ChoiceKind::AllowOnce),
            offered(&format!("Allow, and {lets}"), ChoiceKind::AllowAlways),
            offered("Deny", ChoiceKind::RejectOnce),
        ];
        assert_eq!(
            names(&antigravity),
            [
                ("Allow".into(), None),
                ("Allow, always".into(), Some(format!("Allow, always: {lets}"))),
                ("Deny".into(), None)
            ]
        );
    }

    #[test]
    fn a_choice_keeps_its_agents_name_where_a_short_one_would_not_tell_it_apart() {
        let short = [offered("Allow", ChoiceKind::AllowOnce), offered("Always allow", ChoiceKind::AllowAlways)];
        assert_eq!(names(&short), [("Allow".into(), None), ("Always allow".into(), None)]);
        let told = [offered("No, and tell it what to do differently", ChoiceKind::RejectOnce)];
        assert_eq!(names(&told), [("No, and tell it what to do differently".into(), None)]);
        let two = [
            offered("Allow every edit in this folder", ChoiceKind::AllowAlways),
            offered("Allow every edit on this computer", ChoiceKind::AllowAlways),
        ];
        assert_eq!(
            names(&two),
            [("Allow every edit in this folder".into(), None), ("Allow every edit on this computer".into(), None)]
        );
    }

    #[test]
    fn allows_card_ignores_card_shortcut_while_answer_is_in_flight() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
        use nsh_testing::Headless;

        #[component]
        fn InFlightHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-request-card-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            let kb = desk.keybindings();
            kb.set_arrival_guard_ms(0);
            provide_context(kb);

            let sid = SessionId("w-watch".into());
            let req = Request {
                id: "watch-perm-1".into(),
                title: "Watch tests in the background?".into(),
                what: Some("cargo test".into()),
                choices: vec![
                    offered("Start watch", ChoiceKind::AllowOnce),
                    offered("Decline", ChoiceKind::RejectOnce),
                ],
                plan: None,
                questions: Vec::new(),
                details: Vec::new(),
                errand: None,
                url: None,
            };
            host.mark_answering(&sid, "watch-perm-1");
            let fired = signal(String::new());
            let try_shortcut = move || {
                let ran = kb.dispatch_action(ActionId::CardPrimary);
                let trouble = desk.trouble().map(|t| t.to_string()).unwrap_or_default();
                fired.set(format!("ran:{ran},trouble:{trouble}"));
            };
            let clear = move || {
                host.hear_for_test(icebow_client::Update::Sessions(Vec::new()));
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .child(nsh_base::button().test_id("fire").on_press(try_shortcut).child(text("Fire")))
                    .child(nsh_base::button().test_id("clear").on_press(clear).child(text("Clear")))
                    .child(text(move || SharedString::from(fired.get())))
                    .child(allows(desk, host, sid.clone(), req.clone(), SharedString::from("On this computer")))
            })
        }

        let mut config = EngineConfig::new(Root::of::<InFlightHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(640.0), Points(480.0));
        config.environment.reduce_motion = true;
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:Start watch").unwrap();
        // While in flight, CardPrimary is suppressed cleanly with no duplicate send or toast.
        app.press("id:fire").unwrap();
        app.wait_for("text:ran:false,trouble:").unwrap();

        // Once the in-flight lock clears, CardPrimary reaches host.choose again (unconnected test
        // host reports the offline notice).
        app.press("id:clear").unwrap();
        app.press("id:fire").unwrap();
        app.wait_for("text:/ran:false,trouble:.+/").unwrap();
    }
}
