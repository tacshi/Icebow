//! The field a person writes in about words they quote: a small Line of its own, where sessions are
//! offered and shown as chips as in the Line the quote goes with.

use std::rc::Rc;

use nsh_core::prelude::*;

use super::super::{LINE, mention::Naming};
use super::{Asked, Choosing, Composer, LineField, Offer, offers::offer_list_in_card};
use crate::{
    i18n::l,
    ui::{button::LINE_BUTTON, icons::Icon, room},
};

type SessionOffers = Rc<dyn Fn(&Asked, &str) -> Vec<SessionOffer>>;

/// What the replies to quotes in the views below can name, given by the screen of the Line they
/// go with.
#[derive(Clone)]
pub struct ReplyNames {
    /// What the Line's words can name: a reply is sent from there.
    pub naming: Naming,
    /// The sessions to offer for what is asked in a reply, given all that is written in it.
    pub offers: SessionOffers,
}

/// A session offered while a reply is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOffer {
    /// Tells it from every other session offered, two computers' sessions of one id included.
    pub key: SharedString,
    pub id: SharedString,
    /// The computer to name with it, where its id alone would mean another session.
    pub on: Option<SharedString>,
    pub under: SharedString,
}

impl SessionOffer {
    fn shown(&self) -> Offer {
        Offer { key: self.key.clone(), emblem: Icon::At.into(), title: self.id.clone(), under: self.under.clone() }
    }
}

/// The field of a quote's reply, which is `typed` in it: a return keeps it with `keep`, or picks
/// the session chosen while some are offered. The offers go over the field, in the same card.
pub fn reply_field(
    field: LineField,
    typed: Signal<String>,
    placeholder: impl Fn() -> String + 'static,
    names: Option<ReplyNames>,
    keep: impl Fn() + Copy + 'static,
) -> (View, impl IntoElement) {
    let (naming, offers) = names.map(|names| (names.naming, names.offers)).unzip();
    if let Some(naming) = &naming {
        provide_context(naming.clone());
    }
    let offered = computed(move || {
        let (Some(offers), Some(asked)) = (offers.as_ref(), field.asked()) else { return Vec::new() };
        typed.with(|typed| offers(&asked, typed))
    });
    let chosen = signal(0_usize);
    effect(move || {
        let _ = field.asked();
        chosen.set(0);
    });
    let step = move |by: isize| {
        let shown = offered.with_untracked(Vec::len);
        if shown > 0 {
            chosen.update(|at| *at = (*at as isize + by).rem_euclid(shown as isize) as usize);
        }
    };
    let pick = move |key: &SharedString| {
        let picked = offered.with_untracked(|all| all.iter().find(|session| session.key == *key).cloned());
        if let Some(session) = picked {
            field.insert_session(&session.id, session.on.as_deref());
        }
    };
    let take = move || {
        field.sync();
        let at = chosen.get_untracked();
        match offered.with_untracked(|all| all.get(at).or(all.first()).map(|session| session.key.clone())) {
            Some(key) => pick(&key),
            None => keep(),
        }
    };
    let returned = signal(0_u64);
    field.takes_soft_return();
    effect(move || {
        // Both are read each time, so that a return of either kind is still heard after the other.
        if returned.get() + field.soft_returned() > 0 {
            untracked(take);
        }
    });
    let size = if room::fingers() { 16.0 } else { 14.0 };
    let written = Composer {
        draft: typed,
        returned,
        chose_files: signal(0),
        blank: signal(true),
        handle: field,
        on_files: None,
        naming,
        spell_check: Some(Rc::new(|| false)),
        has_prediction: computed(|| false),
        accepted_prediction: signal(0),
    }
    .build(placeholder, size, LINE, LINE_BUTTON, true);
    let list = offer_list_in_card(
        l("app.sessions_composer.point_at"),
        move || offered.with(|all| all.iter().map(SessionOffer::shown).collect()),
        Choosing { at: move || chosen.get(), by: step, field },
        pick,
    );
    (view().flex_1().min_w(px(0.0)).child(written), list)
}
