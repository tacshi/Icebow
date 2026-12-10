//! What a session's agent asks the person, as cards in the session: leave to do something, a plan
//! to read and approve, or questions to answer; and which answer each offers first.

use alton_proto::{Call, Choice, ChoiceKind, ErrandOffer, Request, SessionId};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    ui::{
        Answers, ErrandSelection, Size, Variant, asking_card, button, errand_request_body, plan_tile, questions_form,
        request_card,
    },
};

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
    allows(host, session, request, place).into_element()
}

/// The buttons that answer a plan, as its agent names them: its first "yes" leads, and its "no"
/// warns. Once the person has said something about the plan, sending that back leads instead, and
/// the plain "no", which would leave what they said unsent, is not offered.
pub(in crate::screens) fn plan_buttons(
    host: Host,
    session: &SessionId,
    request: &Request,
    saying: impl Fn() -> bool + Copy + 'static,
    then: impl Fn() + Copy + 'static,
) -> Vec<AnyElement> {
    let leads = lead(request).map(|lead| lead.id.clone());
    let (session, asked) = (stored(session.clone()), stored(request.id.clone()));
    let each = |offered: &Choice| {
        let (chosen, name) = (stored(offered.id.clone()), stored(SharedString::from(offered.name.trim().to_owned())));
        let shown = move |variant: Variant| {
            button(variant, Size::Sm, name.get()).on_press(move || {
                host.choose(&session.get(), &asked.get(), &chosen.get());
                then();
            })
        };
        let quiet = move || !saying();
        match offered.kind {
            ChoiceKind::RejectOnce | ChoiceKind::RejectAlways => {
                when(quiet, move || shown(Variant::Danger)).into_element()
            }
            _ if leads.as_deref() == Some(offered.id.as_str()) => {
                when(quiet, move || shown(Variant::Primary)).otherwise(move || shown(Variant::Default)).into_element()
            }
            _ => shown(Variant::Default).into_element(),
        }
    };
    request.choices.iter().map(each).collect()
}

/// The plan the agent asks to carry out: its name and how it begins, which open it whole, and the
/// agent's answers to it. What is said in the line meanwhile sends it back to planning with that.
fn planned(desk: Desk, host: Host, session: SessionId, request: Request, place: SharedString) -> impl IntoElement {
    let plan = stored(SharedString::from(request.plan.clone().unwrap_or_default()));
    let open = stored(session.clone());
    let tile = plan_tile(move || plan.get(), move || desk.stage().open_plan_in_stage(host, &open.get()));
    let choices = plan_buttons(host, &session, &request, || false, || {});
    let means = vec!["Or say below what to change in it, and it plans again.".into()];
    asking_card(SharedString::from(request.title), tile, place, choices, means)
}

/// What the agent asks the person to answer: each question, its options to pick and room for the
/// person's own words, then Answer, or Skip.
fn questions(host: Host, session: SessionId, request: Request, place: SharedString) -> impl IntoElement {
    let answers = Answers::to(&request.questions);
    let form = questions_form(&request.questions, answers, &request.title);
    let (to, asked) = (stored(session.clone()), stored(request.id.clone()));
    let answer = button(Variant::Primary, Size::Sm, "Answer").disabled(move || !answers.given()).on_press(move || {
        host.command(Call::Reply { session: to.get(), request: asked.get(), answers: answers.all() })
    });
    let skips = request.choices.iter().map(|skip| {
        let (chosen, name) = (stored(skip.id.clone()), SharedString::from(skip.name.clone()));
        button(Variant::Default, Size::Sm, name).on_press(move || host.choose(&to.get(), &asked.get(), &chosen.get()))
    });
    let choices: Vec<_> = std::iter::once(answer).chain(skips).collect();
    asking_card(SharedString::from(request.title), form, place, choices, Vec::new())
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
            SharedString::from("Start a session")
        } else {
            SharedString::from(format!("Start a session on {}", offer.computer))
        }
    } else {
        let joined = offer.folders.join(", ");
        if offer.here {
            SharedString::from(format!("Start a session in {joined}"))
        } else {
            SharedString::from(format!("Start a session in {joined} on {}", offer.computer))
        }
    };
    let choices: Vec<_> = request
        .choices
        .iter()
        .zip(named)
        .map(|(offered, (name, _))| {
            let is_lead = leads.as_deref() == Some(offered.id.as_str());
            let variant = match offered.kind {
                ChoiceKind::RejectOnce | ChoiceKind::RejectAlways => Variant::Danger,
                _ if is_lead => Variant::Primary,
                _ => Variant::Default,
            };
            let is_allow = matches!(offered.kind, ChoiceKind::AllowOnce | ChoiceKind::AllowAlways);
            let (session, asked, chosen) = (session.clone(), request.id.clone(), offered.id.clone());
            let fallback = stored(name.clone());
            let btn = if is_lead {
                button(variant, Size::Sm, move || selection.primary_label(&fallback.get()))
            } else {
                button(variant, Size::Sm, name)
            };
            btn.on_press(move || {
                if is_allow && let Some((override_agent, override_chosen)) = selection.override_payload() {
                    host.command(Call::Choose {
                        session: session.clone(),
                        request: asked.clone(),
                        choice: chosen.clone(),
                        override_agent,
                        override_chosen,
                    });
                } else {
                    host.choose(&session, &asked, &chosen);
                }
            })
        })
        .collect();
    let body = errand_request_body(selection, SharedString::from(request.what.unwrap_or_default()), request.details);
    asking_card(title, body, place, choices, means)
}

/// Leave to do something: what it is, and the agent's answers, each "always" short on its button
/// and said whole under them.
fn allows(host: Host, session: SessionId, request: Request, place: SharedString) -> impl IntoElement {
    let leads = lead(&request).map(|lead| lead.id.clone());
    let named = named(&request.choices);
    let means = named.iter().filter_map(|(_, means)| means.clone()).collect();
    let choices: Vec<_> = request
        .choices
        .iter()
        .zip(named)
        .map(|(offered, (name, _))| {
            let variant = match offered.kind {
                ChoiceKind::RejectOnce | ChoiceKind::RejectAlways => Variant::Danger,
                _ if leads.as_deref() == Some(offered.id.as_str()) => Variant::Primary,
                _ => Variant::Default,
            };
            let (session, asked, chosen) = (session.clone(), request.id.clone(), offered.id.clone());
            button(variant, Size::Sm, name).on_press(move || host.choose(&session, &asked, &chosen))
        })
        .collect();
    request_card(
        SharedString::from(request.title),
        SharedString::from(request.what.unwrap_or_default()),
        request.details,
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
                Some((plain, more)) => (format!("{plain}, always"), Some(more.to_owned())),
                None if never => ("Never allow".to_owned(), Some(name.to_owned())),
                None => ("Always allow".to_owned(), Some(name.to_owned())),
            }
        })
        .collect();
    named
        .iter()
        .zip(choices)
        .map(|((button, means), offered)| {
            let alone = named.iter().filter(|(other, _)| other == button).count() == 1;
            match means {
                Some(means) if alone => (button.clone().into(), Some(format!("{button}: {means}").into())),
                _ => (offered.name.trim().to_owned().into(), None),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
