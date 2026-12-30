//! What agents read and change of Icebow's settings: of this computer, of those paired with it, and
//! of the app the person uses. Each change goes by how much say the catalog of settings gives the
//! person in it.

mod held;
mod pick;
mod rows;

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use anyhow::{Result, anyhow, bail};
use icebow_proto::{
    AppAct, Choice, ChoiceKind, ICEBOW, Item, PluginCardAction, PluginCardBlock, PluginCardListItem, PluginCardTone,
    Request, RequestDetail, SETTINGS_REQUEST, SessionId, SettingChange, SettingGuard, SettingPlace, setting,
};
use serde::{Deserialize, Serialize};

use self::{
    held::{Held, Which},
    rows::Row,
};
use super::{NO, YES, brief, refused};
use crate::{host::Host, machine::time::now_ms};

const UNDO: &str = "undo";
/// How many settings one change may be of, so that the person can read what they allow.
const MOST: usize = 20;
const NOTHING: &str = "No setting was changed.";

static ASKED: AtomicU64 = AtomicU64::new(1);

/// What an agent asks to have changed, and where.
pub(crate) struct Asked {
    pub computer: String,
    pub device: String,
    pub changes: Vec<SettingChange>,
    pub why: String,
}

/// The settings that have to do with `about`, or all of them in brief, in words for an agent.
pub(crate) async fn read(
    host: &Arc<Host>,
    session: &SessionId,
    computer: &str,
    device: &str,
    about: &str,
) -> Result<String> {
    let mut held = Vec::new();
    let mut unheard = String::new();
    if device.trim().is_empty() {
        held.push(Held::computer(host, computer).await?);
    }
    if !device.trim().is_empty() || computer.trim().is_empty() {
        match Held::app(host, session, device).await {
            Ok(app) => held.push(app),
            Err(why) if held.is_empty() => return Err(why),
            Err(why) => unheard = format!("\n\nThe settings of the app itself are not here: {why}"),
        }
    }
    let words: Vec<String> = about
        .to_lowercase()
        .split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| word.strip_suffix('s').filter(|word| word.len() > 2).unwrap_or(word).to_owned())
        .collect();
    let told: Vec<String> = held.iter().filter_map(|held| held.told(&words)).collect();
    if told.is_empty() {
        bail!(
            "No setting has to do with \u{201c}{}\u{201d}. Leave `about` out to list them all.{unheard}",
            about.trim()
        )
    }
    Ok(told.join("\n\n") + &unheard)
}

/// A setting to change, as it is, and what to.
struct Planned {
    row: Row,
    to: String,
}

impl Planned {
    fn line(&self) -> String {
        format!("{}: {} \u{2192} {}", self.row.label, self.row.shown(&self.row.value), self.row.shown(&self.to))
    }
}

/// What to change of one computer or app.
struct Plan {
    held: Held,
    changes: Vec<Planned>,
}

/// What to change for `asked`, without what is so already.
async fn plans(host: &Arc<Host>, session: &SessionId, asked: &Asked) -> Result<Vec<Plan>> {
    let of = |place: SettingPlace| {
        asked.changes.iter().filter(move |change| setting(&change.key).is_none_or(|(one, _)| one.place == place))
    };
    let mut plans = Vec::new();
    if of(SettingPlace::Device).any(|change| setting(&change.key).is_some()) {
        plans.push((Held::app(host, session, &asked.device).await?, SettingPlace::Device));
    }
    // What is no setting at all is said to be none by the computer.
    if plans.is_empty() || of(SettingPlace::Computer).next().is_some() {
        plans.push((Held::computer(host, &asked.computer).await?, SettingPlace::Computer));
    }
    let planned = |(held, place): (Held, SettingPlace)| {
        let mut changes: Vec<Planned> = Vec::new();
        for change in of(place) {
            let row = held.row(&change.key)?;
            let to = row.wanted(change.value.as_deref()).map_err(|why| anyhow!(why))?;
            if changes.iter().any(|other| other.row.key() == row.key()) {
                bail!("{} is in there twice.", row.key())
            }
            if to != row.value {
                changes.push(Planned { row, to });
            }
        }
        Ok(Plan { held, changes })
    };
    let plans = plans.into_iter().map(planned).collect::<Result<Vec<_>>>()?;
    Ok(plans.into_iter().filter(|plan| !plan.changes.is_empty()).collect())
}

fn request(plans: &[Plan], guard: SettingGuard, why: &str) -> Request {
    let names: Vec<&str> = plans.iter().map(|plan| plan.held.name.as_str()).collect();
    let on = names.join(" and ");
    let one = plans.iter().map(|plan| plan.changes.len()).sum::<usize>() == 1;
    let (title, warning) = match (guard, one) {
        (SettingGuard::Guardrail, _) => (
            format!("Change what agents may do on {on}?"),
            // Said in the person's language by the app, as all that is not in their or an agent's words.
            "This changes what agents may do without you, what they are told, or how this is reached.\n\n",
        ),
        (_, true) => (format!("Change this setting on {on}?"), ""),
        (_, false) => (format!("Change these settings on {on}?"), ""),
    };
    let lines: Vec<String> = plans.iter().flat_map(|plan| plan.changes.iter().map(Planned::line)).collect();
    let mut details = Vec::new();
    for change in plans.iter().flat_map(|plan| &plan.changes) {
        let label = &change.row.label;
        let mut whole = |label: String, value: &str| {
            details.extend(change.row.in_full(value).map(|text| RequestDetail { label, text: text.into_owned() }));
        };
        whole(format!("{label}, as it would be"), &change.to);
        whole(format!("{label}, as it is"), &change.row.value);
    }
    let why = brief(why);
    let why = if why.is_empty() { why } else { format!("{why}\n\n") };
    let choice = |id: &str, name: &str, kind| Choice { id: id.to_owned(), name: name.to_owned(), kind };
    Request {
        id: format!("{SETTINGS_REQUEST}{}", ASKED.fetch_add(1, Ordering::Relaxed)),
        title,
        what: Some(format!("{why}{warning}{}", lines.join("\n"))),
        choices: vec![choice(YES, "Yes", ChoiceKind::AllowOnce), choice(NO, "No", ChoiceKind::RejectOnce)],
        plan: None,
        questions: Vec::new(),
        details,
        errand: None,
        url: None,
    }
}

/// Changes settings for the agent of `session`, once the person allows those that need it, and says
/// in words how it went. They are asked each time, also where agents start sessions unasked.
pub(crate) async fn change(host: &Arc<Host>, session: &SessionId, asked: Asked, wait: u64) -> Result<String> {
    match asked.changes.len() {
        0 => bail!("Say which settings to change in `changes`, each with its `key` and `value`."),
        1..=MOST => {}
        more => bail!("That is {more} settings at once: {MOST} at most, so that the person can read them."),
    }
    let theirs = |change: &&SettingChange| {
        setting(&change.key).is_some_and(|(one, id)| one.guard_of(id) == SettingGuard::Person)
    };
    if let Some(change) = asked.changes.iter().find(theirs) {
        if asked.changes.len() > 1 {
            bail!("Only the person changes {}. Change it by itself, and its page opens for them.", change.key)
        }
        return hand_over(host, session, &asked, &change.key).await;
    }
    let mut plans = plans(host, session, &asked).await?;
    let guards = plans.iter().flat_map(|plan| plan.changes.iter().map(|change| change.row.guard));
    let Some(guard) = guards.max() else { return Ok(format!("It is so already. {NOTHING}")) };
    if guard > SettingGuard::Free {
        if let Some(why) = refused(host, session, request(&plans, guard, &asked.why), wait, NOTHING).await? {
            return Ok(why);
        }
        // They may have changed some themselves while they were asked.
        for plan in &mut plans {
            plan.held = Held::again(host, &plan.held.which(), &plan.held.name).await?;
            for change in &plan.changes {
                if plan.held.row(&change.row.key())?.value != change.row.value {
                    bail!("{} was changed while the person was asked. {NOTHING} Read it again first.", change.row.label)
                }
            }
        }
    }
    made(host, session, plans).await
}

/// Opens the page of Settings where the person does what `key` is of themself.
async fn hand_over(host: &Arc<Host>, session: &SessionId, asked: &Asked, key: &str) -> Result<String> {
    let Some((one, _)) = setting(key) else { bail!("There is no setting called {key}.") };
    let (app, name) = host.app_for(session, &asked.device)?;
    host.ask_app(&app, AppAct::Open { page: one.page.to_owned() }).await?;
    host.step(session, &format!("Opened Settings for {}", one.name));
    Ok(format!(
        "Only the person changes {}. Settings \u{2192} {} is now open for them on {name}: tell them what to do there, \
         and never ask them for a password or a key in the chat.",
        one.name, one.page
    ))
}

/// What the changes on one card were, as they are kept to be undone from the session it is in.
#[derive(Debug, Serialize, Deserialize)]
struct Kept {
    session: SessionId,
    made: Vec<Made>,
}

/// A change that was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Made {
    of: Which,
    name: String,
    key: String,
    before: String,
    after: String,
}

/// The card of a change in the chat: what of it, and whether it can be undone from there.
fn card(id: &str, title: &str, items: Vec<PluginCardListItem>, undo: bool) -> Item {
    let action = PluginCardAction { id: UNDO.into(), label: "Undo".into(), primary: false, open_canvas: String::new() };
    Item::PluginCard {
        plugin: ICEBOW.to_owned(),
        card_id: id.to_owned(),
        title: title.to_owned(),
        subtitle: String::new(),
        body: String::new(),
        blocks: vec![PluginCardBlock::List { items }],
        tone: PluginCardTone::Neutral,
        actions: if undo { vec![action] } else { Vec::new() },
    }
}

/// A setting on a card: `went` is what became of it, on the computer or app called `name`.
fn listed(label: &str, name: &str, went: String) -> PluginCardListItem {
    PluginCardListItem {
        title: label.to_owned(),
        subtitle: went,
        detail: name.to_owned(),
        tone: PluginCardTone::Neutral,
    }
}

async fn made(host: &Arc<Host>, session: &SessionId, plans: Vec<Plan>) -> Result<String> {
    let (mut kept, mut items, mut lines, mut failed) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    // Undo puts back all that is on the card, or is not offered.
    let mut undoes = true;
    for Plan { held, changes } in &plans {
        let all: Vec<ToSet<'_>> = changes.iter().map(|change| (held, &change.row, change.to.as_str())).collect();
        let went = set_all(host, &all).await;
        let of = held.which();
        let now = Held::again(host, &of, &held.name).await.ok();
        for (change, went) in changes.iter().zip(went) {
            if let Err(why) = went {
                failed.push(format!("{}: {why}", change.row.label));
                continue;
            }
            let (key, before) = (change.row.key(), change.row.value.clone());
            // As it is kept, which may be put otherwise than it was asked for; one that takes a
            // while to change is not there yet.
            let is_now = now.as_ref().and_then(|now| now.row(&key).ok()).map(|row| row.value);
            let after = is_now.filter(|now| *now != before).unwrap_or_else(|| change.to.clone());
            undoes &= change.row.can_be_undone(&after);
            let detail = format!("{} \u{2192} {}", change.row.shown(&before), change.row.shown(&after));
            items.push(listed(&change.row.label, &held.name, detail));
            lines.push(format!("{} on {}", change.line(), held.name));
            kept.push(Made { of: of.clone(), name: held.name.clone(), key, before, after });
        }
    }
    if kept.is_empty() {
        bail!("{NOTHING} {}", failed.join(" "))
    }
    let title = match kept.len() {
        1 => "Changed a setting".to_owned(),
        many => format!("Changed {many} settings"),
    };
    let id = format!("settings-{}-{}", now_ms(), ASKED.fetch_add(1, Ordering::Relaxed));
    let kept = Kept { session: session.clone(), made: kept };
    let undoes = undoes && host.keep_settings_change(&id, &serde_json::to_string(&kept)?).is_ok();
    host.record_spawned(session, card(&id, &title, items, undoes));
    let mut told = format!("Changed:\n- {}\nThe person sees this in the chat", lines.join("\n- "));
    told.push_str(if undoes { " and can undo it there." } else { "." });
    if !failed.is_empty() {
        told.push_str(&format!("\nNot changed:\n- {}", failed.join("\n- ")));
    }
    Ok(told)
}

/// A setting of what holds it, and what to set it to.
type ToSet<'a> = (&'a Held, &'a Row, &'a str);

/// Sets each of `all`, trying again what could not be set before the rest was, as a proxy is turned
/// on only once it has an address. Gives how each went.
async fn set_all(host: &Arc<Host>, all: &[ToSet<'_>]) -> Vec<Result<(), String>> {
    let mut went: Vec<Result<(), String>> = all.iter().map(|_| Err(String::new())).collect();
    loop {
        let left = went.iter().filter(|went| went.is_err()).count();
        for ((held, row, to), went) in all.iter().zip(&mut went) {
            if went.is_err() {
                *went = held.set(host, row, to).await.map_err(|why| format!("{why:#}"));
            }
        }
        let still = went.iter().filter(|went| went.is_err()).count();
        if still == 0 || still == left {
            return went;
        }
    }
}

/// Does what the person pressed on the card `id` of a change: undoing it is all there is.
pub(crate) async fn press(host: &Arc<Host>, session: &SessionId, id: &str, action: &str) -> Result<()> {
    if action != UNDO {
        bail!("That card has no such button.")
    }
    undo(host, session, id).await
}

/// Puts back what the change of the card `id` changed, but for what was changed again since.
async fn undo(host: &Arc<Host>, session: &SessionId, id: &str) -> Result<()> {
    let Some(kept) = host.settings_change(id)? else { bail!("That change is too old to undo.") };
    let Kept { session: of, mut made } = serde_json::from_str(&kept)?;
    if of != *session {
        bail!("That change was made in another session. Undo it there.")
    }
    made.reverse();
    let mut held: Vec<Held> = Vec::new();
    let (mut items, mut todo) = (Vec::new(), Vec::new());
    for one in made {
        let at = match held.iter().position(|held| held.which() == one.of) {
            Some(at) => at,
            None => {
                held.push(Held::again(host, &one.of, &one.name).await?);
                held.len() - 1
            }
        };
        let row = held[at].row(&one.key)?;
        if row.value == one.after {
            todo.push((at, row, one));
        } else {
            items.push(listed(&row.label, &one.name, "Changed since, so left as it is".to_owned()));
        }
    }
    let all: Vec<ToSet<'_>> =
        todo.iter().map(|(at, row, one): &(usize, Row, Made)| (&held[*at], row, one.before.as_str())).collect();
    let went = set_all(host, &all).await;
    let undone = went.iter().any(Result::is_ok);
    if let Some(Err(why)) = went.first().filter(|_| !undone) {
        bail!("{why}")
    }
    for ((_, row, one), went) in todo.iter().zip(went) {
        let back = || format!("{} \u{2192} {}", row.shown(&one.after), row.shown(&one.before));
        items.push(listed(&row.label, &one.name, went.map_or_else(|why| why, |()| back())));
    }
    host.forget_settings_change(id)?;
    let title = if !undone { "Changed again since, so nothing was undone" } else { "Undid a change of settings" };
    host.record_spawned(session, card(id, title, items, false));
    Ok(())
}
