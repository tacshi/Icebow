//! Sending to another agent without typing its `@`, as with a TV remote's Hold OK: what is written
//! in the Line, or with nothing written, a review of the changes. An agent is picked, and its model
//! where the one it was last asked for is not wanted.

use std::{collections::HashMap, rc::Rc};

use icebow_proto::OptionKind;
use nsh_core::{keymap::When, prelude::*};

use super::{active_model_name, provider_about, provider_apart, sidecar_option_choices};
use crate::{
    desk::{Desk, ForAnother, ProviderOffer},
    i18n::{tr, tr_args},
    keybindings::{ActionId, LastInput, NavHandlers, NavMode, NavPriority, NavZone, focus_scope},
    timeline::naming,
    ui::{Icon, LineField, SendToHint, SendToList, SendToRow, SidecarOptionChoice, held_mic, merge_dictation},
    voice,
};

const REVIEW: &str = "Review the current changes. Report concrete findings with `file:line` references, the most \
                      serious first, and end with a clear verdict. Don't edit anything.";
/// What the key of a model's row begins with, its value following: none for the agent's own default.
const MODEL: &str = "model:";

/// The agents to send to, while they are listed.
#[derive(Clone, Copy)]
pub(super) struct SendTo {
    desk: Desk,
    field: LineField,
    sends: Signal<Option<ForAnother>>,
    /// The agent chosen by its id, else the first.
    agent: Signal<Option<String>>,
    /// Each agent's model as chosen since they were listed: `None` for its own default.
    models: Signal<HashMap<String, Option<String>>>,
    /// Whether the models of the agent chosen are listed.
    inside: Signal<bool>,
    /// What a review is to look at most.
    focus: Signal<String>,
    had_keyboard: Stored<bool>,
}

impl SendTo {
    pub(super) fn new(desk: Desk, field: LineField) -> Self {
        Self {
            desk,
            field,
            sends: signal(None),
            agent: signal(None),
            models: signal(HashMap::new()),
            inside: signal(false),
            focus: signal(String::new()),
            had_keyboard: stored(false),
        }
    }

    pub(super) fn is_open(self) -> bool {
        self.sends.with(Option::is_some)
    }

    /// Lists the agents, and says whether they are listed: not while the remote is elsewhere, nor
    /// with nothing to send or to review.
    pub(super) fn open(self) -> bool {
        if untracked(|| self.is_open()) {
            return true;
        }
        self.field.sync();
        let here = self.desk.keybindings().nav().mode_untracked() == NavMode::Session;
        let Some(sends) = untracked(|| self.desk.for_another()).filter(|_| here) else { return false };
        let draft = self.desk.drafts().draft().get_untracked();
        let named = untracked(|| self.desk.provider_named_first(&draft)).map(|offer| offer.agent.id);
        // One already named goes with the model the Line shows for it, its own default too.
        let models = named.iter().map(|id| (id.clone(), untracked(|| self.desk.sidecar_draft_for(id).model))).collect();
        self.had_keyboard.replace(untracked(|| self.field.is_focused()));
        self.field.blur();
        batch(|| {
            self.models.set(models);
            self.agent.set(named);
            self.inside.set(false);
            self.focus.set(String::new());
            self.sends.set(Some(sends));
        });
        true
    }

    /// Puts the agents away, leaving the keyboard with whatever has it.
    pub(super) fn dismiss(self) {
        self.sends.set(None);
    }

    /// Puts the agents away, and gives the keyboard back to the Line: where it was, or where one who
    /// is at the keyboard goes on.
    fn close(self) {
        self.dismiss();
        if self.had_keyboard.replace(false) || !untracked(|| self.by_remote()) {
            self.field.focus();
        }
    }

    fn by_remote(self) -> bool {
        matches!(self.desk.keybindings().last_input(), LastInput::Plugin(_))
    }

    /// The agents that can be sent to, the one last picked first.
    fn offers(self) -> Vec<ProviderOffer> {
        let mut offers = self.desk.askable_providers();
        let last = self.desk.prefs().sent_to().into_iter().next();
        if let Some(at) = last.and_then(|(id, _)| offers.iter().position(|offer| offer.agent.id == id)) {
            offers[..=at].rotate_right(1);
        }
        offers
    }

    fn chosen(self) -> Option<ProviderOffer> {
        let mut offers = self.offers();
        let at = self.agent.with(|id| offers.iter().position(|offer| Some(&offer.agent.id) == id.as_ref()));
        (!offers.is_empty()).then(|| offers.swap_remove(at.unwrap_or(0)))
    }

    /// The models of `offer`, its own default first, with the one it would be asked for chosen.
    fn models_of(self, offer: &ProviderOffer) -> Vec<SidecarOptionChoice> {
        let id = &offer.agent.id;
        let before = || self.desk.prefs().sent_to().into_iter().find(|(known, _)| known == id).and_then(|(_, m)| m);
        let wanted = self.models.with(|models| models.get(id).cloned()).unwrap_or_else(before);
        let mut choices = sidecar_option_choices(&offer.agent.options, OptionKind::Model, wanted.as_deref());
        // One it no longer has leaves it its own.
        if !choices.iter().any(|choice| choice.chosen)
            && let Some(own) = choices.first_mut()
        {
            own.chosen = true;
        }
        choices
    }

    fn rows(self) -> Vec<SendToRow> {
        if self.inside.get() {
            let Some(offer) = self.chosen() else { return Vec::new() };
            let row = |choice: SidecarOptionChoice| SendToRow {
                key: SharedString::from(format!("{MODEL}{}", choice.key)),
                emblem: Icon::of_agent(&offer.agent.name).into(),
                title: choice.name,
                under: choice.about,
                leads_on: false,
            };
            return self.models_of(&offer).into_iter().map(row).collect();
        }
        let now = self.desk.current().now_ms();
        let row = |offer: ProviderOffer| {
            let models = self.models_of(&offer);
            let picked = models.iter().find(|choice| choice.chosen && !choice.key.is_empty());
            let model = picked.map_or_else(|| active_model_name(&offer.agent.options, &[]), |it| it.name.to_string());
            SendToRow {
                key: offer.agent.id.clone().into(),
                emblem: Icon::of_agent(&offer.agent.name).into(),
                title: naming::role_written(&offer.handle).into(),
                under: provider_about(&offer, provider_apart(&offer), &model, now).into(),
                leads_on: !models.is_empty(),
            }
        };
        self.offers().into_iter().map(row).collect()
    }

    fn chosen_key(self) -> SharedString {
        let Some(offer) = self.chosen() else { return SharedString::default() };
        if !self.inside.get() {
            return offer.agent.id.into();
        }
        let model = self.models_of(&offer).into_iter().find(|choice| choice.chosen).map(|choice| choice.key);
        SharedString::from(format!("{MODEL}{}", model.unwrap_or_default()))
    }

    fn choose(self, key: &str) {
        let Some(model) = key.strip_prefix(MODEL) else { return self.agent.set(Some(key.to_owned())) };
        if let Some(offer) = untracked(|| self.chosen()) {
            let model = (!model.is_empty()).then(|| model.to_owned());
            self.models.update(|models| {
                models.insert(offer.agent.id, model);
            });
        }
    }

    fn step(self, by: isize) {
        let (keys, now) = untracked(|| (self.rows(), self.chosen_key()));
        let at = keys.iter().position(|row| row.key == now).unwrap_or(0);
        if let Some(next) = keys.get(stepped(at, by, keys.len())) {
            self.choose(&next.key);
        }
    }

    fn lead_on(self) {
        let leads = untracked(|| self.chosen().is_some_and(|offer| !self.models_of(&offer).is_empty()));
        self.inside.set(leads);
    }

    fn back(self) {
        if self.inside.get_untracked() { self.inside.set(false) } else { self.close() }
    }

    /// Sends to the agent chosen, by `say`, and keeps it and its model for the next time.
    fn send(self, say: impl Fn(String)) {
        let desk = self.desk;
        let (Some(sends), Some(offer)) = (self.sends.get_untracked(), untracked(|| self.chosen())) else { return };
        if !untracked(|| desk.current().can_send()) {
            return;
        }
        // What was written may have been sent or cleared meanwhile.
        if sends == ForAnother::Draft && untracked(|| desk.for_another()) != Some(ForAnother::Draft) {
            return self.close();
        }
        let picked = untracked(|| self.models_of(&offer)).into_iter().find(|choice| choice.chosen);
        let model = picked.filter(|choice| !choice.key.is_empty()).map(|choice| choice.key.to_string());
        let written = desk.drafts().draft();
        let words = match sends {
            ForAnother::Review => self.focus.with_untracked(|focus| review(focus)),
            ForAnother::Draft => {
                let draft = written.get_untracked();
                untracked(|| desk.said_to_provider(&draft)).map_or(draft.trim(), |(_, said)| said).to_owned()
            }
        };
        desk.prefs().set_sent_to(&offer.agent.id, model.as_deref());
        desk.update_sidecar_draft(&offer.agent.id, |draft| draft.model = model);
        batch(|| {
            self.close();
            written.set(String::new());
            say(format!("{} {words}", naming::role_written(&offer.handle)));
        });
    }

    fn title(self) -> SharedString {
        if self.inside.get() {
            return self.chosen().map(|offer| offer.agent.name.into()).unwrap_or_default();
        }
        match self.sends.get() {
            Some(ForAnother::Draft) => tr("app.line_send_to.send_to"),
            _ => tr("app.line_send_to.review_with"),
        }
    }

    /// What a review is to look at most, and that the microphone is on.
    fn note(self, listening: bool) -> SharedString {
        let focus = self.focus.get();
        let focus = (!focus.is_empty()).then(|| tr_args("app.line_send_to.focus_on", &[("focus", &focus)]));
        let said: Vec<_> = listening.then(|| tr("app.line_send_to.listening")).into_iter().chain(focus).collect();
        said.join(" \u{00b7} ").into()
    }

    fn hints(self) -> Vec<SendToHint> {
        let hint = |key: &str, does: SharedString| SendToHint { key: SharedString::from(key.to_owned()), does };
        let remote = self.by_remote().then(|| self.desk.plugins().remote_buttons());
        let [ok, left, right, back] = match &remote {
            Some(on) => [on.ok.as_str(), &on.left, &on.right, &on.back],
            None => ["\u{21b5}", "\u{2190}", "\u{2192}", "Esc"],
        };
        let mut hints = vec![hint(ok, tr("app.line_send_to.send"))];
        if self.inside.get() {
            hints.push(hint(left, tr("app.line_send_to.back")));
            return hints;
        }
        if self.chosen().is_some_and(|offer| !self.models_of(&offer).is_empty()) {
            hints.push(hint(right, tr("app.line_send_to.models")));
        }
        if let Some(on) = remote.as_ref().filter(|_| voice::available_to_remotes()) {
            let adds = match self.sends.get() {
                Some(ForAnother::Draft) => "app.line_send_to.add_words",
                _ => "app.line_send_to.add_a_focus",
            };
            hints.push(hint(&on.talk, tr(adds)));
        }
        hints.push(hint(back, tr("common.close")));
        hints
    }

    /// The agents, over the Line while they are listed; `say` sends the words that name one.
    pub(super) fn list(self, say: impl Fn(String) + Copy + 'static) -> impl IntoElement {
        when(
            move || self.is_open(),
            move || {
                let nav = self.desk.keybindings().nav();
                // A card behind the agents waits until they are put away: none of the keys are its own
                // meanwhile. Leaving for another mode ends that at once, before they are gone.
                focus_scope(
                    NavZone::Session,
                    move || self.is_open() && nav.mode() == NavMode::Session,
                    true,
                    Some(Rc::new(move || {
                        self.back();
                        true
                    })),
                    move || self.listed(say),
                )
            },
        )
    }

    fn listed(self, say: impl Fn(String) + Copy + 'static) -> impl IntoElement {
        let listening = self.takes_keys(say);
        let inside = self.inside;
        // Found once for all rows: finding it copies every agent and its models.
        let chosen = computed(move || self.chosen_key());
        SendToList {
            title: move || self.title(),
            rows: move || self.rows(),
            chosen: move || chosen.get(),
            note: move || self.note(listening.get()),
            hints: move || self.hints(),
            on_pick: move |key: &SharedString| {
                self.choose(key);
                self.send(say);
            },
            on_lead: move |key: &SharedString| {
                self.choose(key);
                self.lead_on();
            },
            on_back: move || self.back(),
            inside: computed(move || inside.get()),
        }
        .build()
    }

    /// Has the remote and the arrow keys choose, for as long as the agents are listed, and says
    /// whether the remote's microphone is on.
    fn takes_keys(self, say: impl Fn(String) + Copy + 'static) -> ReadSignal<bool> {
        let kb = self.desk.keybindings();
        // What is said goes on from what there is: the draft, or what a review is to look at most.
        let (mic_press, mic_release, listening) = held_mic(kb, move || {
            let into = match self.sends.get_untracked()? {
                ForAnother::Review => self.focus,
                ForAnother::Draft => self.desk.drafts().draft(),
            };
            let before = into.get_untracked();
            Some(Box::new(move |spoken: &str| into.set(merge_dictation(&before, spoken))))
        });
        let does = |act: fn(Self)| -> Option<Rc<dyn Fn() -> bool>> {
            Some(Rc::new(move || {
                act(self);
                true
            }))
        };
        kb.nav().register_nav(
            NavPriority::Overlay,
            move || self.is_open(),
            NavHandlers {
                up: does(|list| list.step(-1)),
                down: does(|list| list.step(1)),
                left: does(|list| list.inside.set(false)),
                right: does(Self::lead_on),
                ok: Some(Rc::new(move || {
                    self.send(say);
                    true
                })),
                hold_ok: does(|_| {}),
                back: does(Self::back),
                // Held, they would reach what is behind the agents.
                hold_left: does(Self::back),
                hold_right: does(Self::lead_on),
                mic_press: Some(mic_press),
                mic_release: Some(mic_release),
            },
        );
        // The same, however the keys and buttons are bound: the Line would send or drop the draft.
        kb.register_action(ActionId::ComposerSend, move || {
            self.send(say);
            true
        });
        kb.register_action(ActionId::NavDismiss, move || {
            self.back();
            true
        });
        kb.register_action(ActionId::ComposerSendTo, || true);
        let takes = KeyOptions { when: When::NotEditing, over_focused: true.into(), ..KeyOptions::default() };
        let steps = KeyOptions { repeat: true, ..takes };
        on_key_with("up", steps, move |_| self.step(-1));
        on_key_with("down", steps, move |_| self.step(1));
        on_key_with("left", takes, move |_| self.inside.set(false));
        on_key_with("right", takes, move |_| self.lead_on());
        // A button of the list with the keyboard is what Return presses.
        on_key_with("enter", KeyOptions { over_focused: false.into(), ..takes }, move |_| self.send(say));
        on_key_with("escape", KeyOptions { when: When::Always, ..takes }, move |_| self.back());
        listening
    }
}

/// The row `by` rows on from `at` in a list of `len`, going round at either end.
fn stepped(at: usize, by: isize, len: usize) -> usize {
    if len == 0 { 0 } else { (at as isize + by).rem_euclid(len as isize) as usize }
}

fn review(focus: &str) -> String {
    let focus = focus.trim();
    if focus.is_empty() { REVIEW.to_owned() } else { format!("{REVIEW}\n\nFocus on: {focus}") }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    use icebow_client::{Link, Update};
    use icebow_proto::{
        AgentOffer, AgentOption, Choice, ChoiceKind, HostSettings, OptionChoice, Request, SessionId, SessionSidecar,
        SessionState, SessionSummary, SidecarAccess,
    };
    use nsh_core::{
        geometry::Size,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;
    use crate::{
        desk::plugins::tv_remote::{RemoteButton, RemoteTrigger, TV_REMOTE_PRESET_KEY, TvRemoteConfig},
        keybindings::Preset,
        screens::{
            sessions::{inbox::gone, sessions},
            settings,
        },
        timeline::Block,
        ui::pressable,
    };

    const BUTTONS: [(&str, RemoteTrigger); 10] = [
        ("hold-ok", RemoteTrigger::hold(RemoteButton::Ok)),
        ("ok", RemoteTrigger::tap(RemoteButton::Ok)),
        ("up", RemoteTrigger::tap(RemoteButton::Up)),
        ("down", RemoteTrigger::tap(RemoteButton::Down)),
        ("left", RemoteTrigger::tap(RemoteButton::Left)),
        ("right", RemoteTrigger::tap(RemoteButton::Right)),
        ("back", RemoteTrigger::tap(RemoteButton::Back)),
        ("hold-left", RemoteTrigger::hold(RemoteButton::Left)),
        ("hold-back", RemoteTrigger::hold(RemoteButton::Back)),
        ("hold-home", RemoteTrigger::hold(RemoteButton::Home)),
    ];
    type Act = Box<dyn Fn()>;

    /// Holds OK with the keyboard where it is: a press of a button on the screen takes it, a remote's
    /// does not.
    const HOLD_OK: &str = "mod+f12";
    /// Opens Glance with the keyboard where it is, for the same reason.
    const GLANCE: &str = "mod+f11";
    const SOON: Duration = Duration::from_secs(5);

    fn agents() -> Vec<AgentOffer> {
        let agent = |id: &str, name: &str| AgentOffer {
            id: id.into(),
            name: name.into(),
            found: true,
            ..AgentOffer::default()
        };
        let choice = |value: &str, name: &str| OptionChoice {
            value: value.into(),
            name: name.into(),
            ..OptionChoice::default()
        };
        let models = AgentOption {
            id: "model".into(),
            name: "Model".into(),
            category: "model".into(),
            choices: vec![choice("quick", "Quick"), choice("deep", "Deep")],
            current: "deep".into(),
            ..AgentOption::default()
        };
        vec![
            agent("claude", "Claude"),
            AgentOffer { options: vec![models], ..agent("codex", "Codex") },
            agent("gemini", "Gemini"),
            AgentOffer { signed_in: Some(false), ..agent("grok", "Grok") },
        ]
    }

    fn resting(id: &str) -> SessionSummary {
        SessionSummary {
            title: id.into(),
            state: SessionState::Done,
            agent: "claude".into(),
            ..gone(&SessionId(id.into()))
        }
    }

    fn asking() -> SessionSummary {
        let offered = |id: &str, name: &str, kind| Choice { id: id.into(), name: name.into(), kind };
        SessionSummary {
            state: SessionState::Waiting,
            request: Some(Request {
                id: "ask-1".into(),
                title: "Run cargo test".into(),
                what: None,
                choices: vec![
                    offered("once", "Allow", ChoiceKind::AllowOnce),
                    offered("always", "Always allow", ChoiceKind::AllowAlways),
                    offered("no", "Reject", ChoiceKind::RejectOnce),
                ],
                plan: None,
                questions: Vec::new(),
                details: Vec::new(),
                errand: None,
                url: None,
            }),
            ..resting("w-one")
        }
    }

    fn side_chat() -> SessionSummary {
        let role = SessionSidecar {
            parent: SessionId("w-two".into()),
            parent_host: None,
            agent_id: "claude".into(),
            handle: "claude".into(),
            label: "Claude".into(),
            access: SidecarAccess::ReadOnly,
            model: None,
            effort: None,
        };
        SessionSummary { role: Some(role), ..resting("w-one") }
    }

    /// The screen of a session Claude runs, with a TV remote and what the session comes to on
    /// buttons, and what was sent, kept, written and gone wrong as text.
    #[component]
    fn RemoteHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            static RUNS: AtomicUsize = AtomicUsize::new(0);
            let run = RUNS.fetch_add(1, Ordering::Relaxed);
            let home = std::env::temp_dir().join(format!("icebow-send-to-{}-{run}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let _ = std::fs::create_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let host = untracked(|| desk.current());
            let offers = move |agents| {
                host.hear_for_test(Update::Settings(Box::new(HostSettings { agents, ..HostSettings::default() })));
            };
            let has = move |one| host.hear_for_test(Update::Sessions(vec![one, resting("w-two")]));
            host.hear_for_test(Update::Link(Link::Connected));
            offers(agents());
            has(resting("w-one"));
            for id in ["w-one", "w-two"] {
                host.hear_for_test(Update::Steps { session: SessionId(id.into()), steps: Vec::new() });
            }
            desk.open_on(&host, &SessionId("w-one".into()));

            let kb = desk.keybindings();
            let remote = desk.plugins().tv_remote();
            remote.set_active(true, TvRemoteConfig::default());
            kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
            kb.set_arrival_guard_ms(0);
            while let Some(step) = untracked(|| settings::welcome_step(desk)) {
                desk.prefs().set_welcomed(step, true);
            }
            cleanup(move || {
                host.end();
                let _ = std::fs::remove_dir_all(&home);
            });

            let sent = move || {
                let blocks = host.open_session().map(|open| host.timeline(&open)).unwrap_or_default();
                let mut asked = blocks.into_iter().filter_map(|block| match block {
                    Block::Role(card) => Some(format!("{}: {}", card.handle, card.asked)),
                    _ => None,
                });
                asked.next_back().unwrap_or_default()
            };
            let kept = move || {
                let one = |(id, model): (String, Option<String>)| format!("{id}={}", model.unwrap_or_default());
                desk.prefs().sent_to().into_iter().map(one).collect::<Vec<_>>().join(",")
            };
            // No host hears an answer here, which the app says for each one tried.
            let trouble = move || desk.trouble().unwrap_or_default();
            let zone = move || SharedString::from(format!("{:?} {:?}", kb.nav().mode(), kb.nav().zone()));
            let anywhere = KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() };
            on_key_with(HOLD_OK, anywhere, move |_| _ = remote.handle_trigger(BUTTONS[0].1, false));
            on_key_with(GLANCE, anywhere, move |_| desk.set_glancing(true));
            let does = |id: &str, act: Act| pressable().test_id(id).size(px(8.0)).on_press(act);
            let mut all = view().flex_row();
            for (id, trigger) in BUTTONS {
                all = all.child(does(id, Box::new(move || _ = remote.handle_trigger(trigger, false))));
            }
            let writes = move |words: &'static str| Box::new(move || desk.drafts().draft().set(words.into()));
            let acts: [(&str, Act); 17] = [
                ("predicts", Box::new(move || has(SessionSummary { next: Some("Fix it".into()), ..resting("w-one") }))),
                ("asks", Box::new(move || has(asking()))),
                ("no-agents", Box::new(move || offers(Vec::new()))),
                ("other-session", Box::new(move || desk.open_on(&host, &SessionId("w-two".into())))),
                ("navigates", Box::new(move || kb.nav().set_mode(NavMode::Navigate))),
                ("commands", Box::new(move || _ = kb.dispatch_action(ActionId::NavPaletteCommands))),
                ("by-command", Box::new(move || _ = kb.dispatch_action(ActionId::ComposerSendTo))),
                ("archives", Box::new(move || has(SessionSummary { archived: true, ..resting("w-one") }))),
                ("in-side-chat", Box::new(move || has(side_chat()))),
                ("no-session", Box::new(move || host.close_session())),
                ("writes", writes("Look here")),
                ("names", writes("@gemini")),
                ("asks-for-default", Box::new(move || desk.update_sidecar_draft("codex", |draft| draft.model = None))),
                ("names-codex", writes("@codex look here")),
                ("guards", Box::new(move || kb.set_arrival_guard_ms(60_000))),
                ("glances", Box::new(move || desk.set_glancing(true))),
                (
                    "fills-the-window",
                    Box::new(move || {
                        desk.stage().toggle(crate::stage::SurfaceId::terminal());
                        desk.stage().toggle_full();
                    }),
                ),
            ];
            for (id, act) in acts {
                all = all.child(does(id, act));
            }
            view()
                .flex_1()
                .child(all)
                .child(text(move || SharedString::from(sent())).test_id("sent"))
                .child(text(move || SharedString::from(kept())).test_id("kept"))
                .child(text(trouble).test_id("trouble"))
                .child(text(zone).test_id("zone"))
                .child(text(move || SharedString::from(desk.drafts().draft().get())).test_id("draft"))
                .child(view().flex_1().child(sessions(desk)))
        })
    }

    struct Tv(Headless);

    impl Tv {
        fn start() -> Result<Self, String> {
            let mut cfg = EngineConfig::new(Root::of::<RemoteHarness>());
            cfg.viewport = Size::new(px(1280.0), px(900.0));
            cfg.environment.os = Os::MacOs;
            cfg.environment.idiom = Idiom::Desktop;
            cfg.environment.reduce_motion = true;
            let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
            app.wait_for("id:hold-ok")?;
            app.settle();
            Ok(Self(app))
        }

        fn press(&mut self, ids: &[&str]) -> Result<(), String> {
            for id in ids {
                self.0.press(&format!("id:{id}"))?;
                self.0.settle();
            }
            Ok(())
        }

        fn listed(&self) -> Result<bool, String> {
            Ok(self.0.screen().count("id:send-to")? > 0)
        }

        fn chosen(&self, key: &str) -> Result<bool, String> {
            self.0.screen().selected(&format!("id:send-to-{key}"))
        }

        /// Runs "Ask another agent…" from the list of commands, where it is offered.
        fn command(&mut self) -> Result<bool, String> {
            let named = format!("text:{}", tr("palette.cmd.send_to.title"));
            self.press(&["commands"])?;
            self.0.wait_for("id:palette-input")?;
            self.0.settle();
            if self.0.screen().count(&named)? == 0 {
                return Ok(false);
            }
            self.0.press(&named)?;
            self.0.wait_for_gone("id:palette-input", SOON)?;
            self.0.settle();
            Ok(true)
        }

        /// Whether an answer to the card was tried.
        fn answers(&self) -> Result<bool, String> {
            Ok(self.says("trouble")? == tr("common.host_did_not_hear").as_ref())
        }

        fn says(&self, id: &str) -> Result<String, String> {
            Ok(self.0.screen().match_texts(&format!("id:{id}"))?.concat())
        }
    }

    #[test]
    fn holding_ok_with_nothing_written_asks_another_agent_for_a_review() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["hold-ok"])?;
        tv.0.wait_for("text:Review with")?;
        assert!(tv.chosen("codex")?, "one other than the session's own comes first");
        assert_eq!(tv.0.screen().count("id:send-to-grok")?, 0, "one signed out can't be asked");
        assert_eq!(tv.0.screen().count("id:send-to-models-gemini")?, 0, "one with no models leads nowhere");

        tv.press(&["ok"])?;
        assert!(!tv.listed()?);
        assert_eq!(tv.says("sent")?, format!("codex: {REVIEW}"));
        assert_eq!(tv.says("kept")?, "codex=");
        assert_eq!(tv.says("draft")?, "");
        Ok(())
    }

    #[test]
    fn a_model_is_picked_with_the_arrows_and_remembered() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["hold-ok", "right"])?;
        assert!(tv.chosen("model:")?, "its own default is chosen until another is");
        tv.press(&["down"])?;
        assert!(tv.chosen("model:quick")?);
        tv.press(&["left"])?;
        assert!(tv.chosen("codex")?);
        tv.press(&["ok"])?;
        assert_eq!(tv.says("kept")?, "codex=quick");

        tv.press(&["hold-ok", "right"])?;
        assert!(tv.chosen("model:quick")?, "the model last asked for is chosen the next time");
        tv.press(&["left", "down", "ok"])?;
        assert_eq!(tv.says("kept")?, "gemini=,codex=quick");
        tv.press(&["hold-ok"])?;
        assert!(tv.chosen("gemini")?, "the one last asked comes first");
        tv.press(&["up"])?;
        assert!(tv.chosen("claude")?, "it goes round from the first to the last");
        Ok(())
    }

    #[test]
    fn holding_ok_on_a_card_still_answers_it() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["asks"])?;
        tv.0.wait_for("text:Run cargo test")?;
        tv.press(&["hold-ok"])?;
        assert!(!tv.listed()?);
        assert!(tv.answers()?);
        Ok(())
    }

    #[test]
    fn holding_ok_on_a_card_just_come_does_nothing_yet() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["guards", "asks"])?;
        tv.0.wait_for("text:Run cargo test")?;
        tv.press(&["hold-ok"])?;
        assert!(!tv.listed()? && !tv.answers()?);
        Ok(())
    }

    #[test]
    fn holding_ok_on_a_waiting_draft_never_answers_a_card() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["predicts", "right"])?;
        assert_eq!(tv.says("draft")?, "Fix it");
        tv.press(&["asks"])?;
        tv.0.wait_for("text:Run cargo test")?;

        tv.press(&["hold-ok"])?;
        tv.0.wait_for("text:Send to")?;
        tv.press(&["hold-ok", "back"])?;
        assert!(!tv.listed()?);
        assert_eq!(tv.says("draft")?, "Fix it", "going back keeps what was written");
        assert!(!tv.answers()?);

        tv.press(&["hold-ok", "down", "ok"])?;
        assert_eq!(tv.says("sent")?, "gemini: Fix it");
        assert_eq!(tv.says("draft")?, "");
        assert!(!tv.answers()?);

        tv.press(&["hold-ok"])?;
        assert!(tv.answers()?, "the card has the press back once nothing waits");
        Ok(())
    }

    #[test]
    fn a_waiting_draft_keeps_the_press_when_there_is_no_agent_to_pick() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["predicts", "right", "asks", "no-agents"])?;
        tv.0.wait_for("text:Run cargo test")?;
        tv.press(&["hold-ok"])?;
        assert!(!tv.listed()?);
        assert!(!tv.answers()?);
        assert_eq!(tv.says("draft")?, "Fix it");
        Ok(())
    }

    #[test]
    fn the_agents_go_away_with_what_they_were_opened_over() -> Result<(), String> {
        for leaves in ["other-session", "navigates", "commands", "back", "hold-left"] {
            let mut tv = Tv::start()?;
            tv.press(&["hold-ok"])?;
            assert!(tv.listed()?);
            tv.press(&[leaves])?;
            tv.0.wait_for_gone("id:send-to", SOON).map_err(|why| format!("{leaves}: {why}"))?;
            assert_eq!(tv.says("sent")?, "", "{leaves} sends nothing");
        }
        Ok(())
    }

    #[test]
    fn the_keyboard_picks_too() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["by-command"])?;
        assert!(tv.chosen("codex")?);
        for (key, then) in [("right", "model:"), ("down", "model:quick"), ("left", "codex"), ("down", "gemini")] {
            tv.0.press_key(key)?;
            tv.0.settle();
            assert!(tv.chosen(then)?, "{key} should choose {then}");
        }
        tv.0.press_key("escape")?;
        tv.0.wait_for_gone("id:send-to", SOON)?;

        tv.press(&["by-command"])?;
        tv.0.press_key("enter")?;
        tv.0.wait_for_gone("id:send-to", SOON)?;
        assert_eq!(tv.says("sent")?, format!("codex: {REVIEW}"));
        Ok(())
    }

    #[test]
    fn a_card_behind_the_agents_hears_none_of_the_keys() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["predicts", "right", "asks"])?;
        tv.0.wait_for("text:Run cargo test")?;
        tv.press(&["hold-ok"])?;
        assert!(tv.listed()?);
        tv.press(&["hold-back"])?;
        for key in ["0", "f2", "1", "2", "3", "i"] {
            tv.0.press_key(key)?;
            tv.0.settle();
            assert!(!tv.answers()?, "{key} answers the card");
        }
        assert!(tv.listed()?);
        tv.press(&["back"])?;
        tv.0.press_key("0")?;
        tv.0.settle();
        assert!(tv.answers()?, "it hears them again once the agents are gone");
        Ok(())
    }

    #[test]
    fn no_key_that_closes_drops_what_is_written() -> Result<(), String> {
        for key in ["backspace", "escape"] {
            let mut tv = Tv::start()?;
            tv.press(&["predicts", "right", "hold-ok", "right"])?;
            assert!(tv.chosen("model:")?);
            tv.0.press_key(key)?;
            tv.0.settle();
            assert!(tv.chosen("codex")?, "{key} goes back to the agents");
            tv.0.press_key(key)?;
            tv.0.wait_for_gone("id:send-to", SOON)?;
            assert_eq!(tv.says("draft")?, "Fix it", "{key} keeps the draft");
        }
        Ok(())
    }

    #[test]
    fn return_presses_the_button_with_the_keyboard() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["by-command"])?;
        tv.0.press_key("shift+tab")?;
        tv.0.press_key("enter")?;
        tv.0.wait_for_gone("id:send-to", SOON)?;
        assert_eq!(tv.says("sent")?, "", "Close closes");

        tv.press(&["by-command"])?;
        tv.0.press_key("tab")?;
        tv.0.press_key("enter")?;
        tv.0.settle();
        assert!(tv.chosen("model:")?, "the button after the agent leads to its models");
        assert_eq!(tv.says("sent")?, "");
        Ok(())
    }

    #[test]
    fn a_row_is_read_with_what_sets_it_apart() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["hold-ok"])?;
        assert_eq!(tv.0.screen().count("label:@codex, Codex \u{b7} Deep")?, 1);
        assert_eq!(tv.0.screen().count("label:Models of @codex")?, 1);
        Ok(())
    }

    #[test]
    fn a_draft_typed_in_the_line_goes_to_an_agent_and_not_to_the_card() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["asks"])?;
        tv.0.wait_for("text:Run cargo test")?;
        tv.0.type_text("role:textbox", "Look here")?;
        tv.0.press_key(HOLD_OK)?;
        tv.0.settle();
        tv.0.wait_for("text:Send to")?;
        assert!(!tv.answers()?);
        tv.press(&["ok"])?;
        assert_eq!(tv.says("sent")?, "codex: Look here");
        assert!(!tv.answers()?);
        Ok(())
    }

    #[test]
    fn a_draft_that_only_names_an_agent_asks_it_for_a_review() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["names", "hold-ok"])?;
        tv.0.wait_for("text:Review with")?;
        assert!(tv.chosen("gemini")?);
        tv.press(&["ok"])?;
        assert_eq!(tv.says("sent")?, format!("gemini: {REVIEW}"));
        assert_eq!(tv.says("draft")?, "");
        Ok(())
    }

    #[test]
    fn the_model_the_line_shows_for_an_agent_is_kept() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["hold-ok", "right", "down", "ok"])?;
        assert_eq!(tv.says("kept")?, "codex=quick");
        tv.press(&["names-codex", "asks-for-default", "hold-ok", "ok"])?;
        assert_eq!(tv.says("sent")?, "codex: look here");
        assert_eq!(tv.says("kept")?, "codex=", "its own default was asked for");
        Ok(())
    }

    #[test]
    fn leaving_for_the_sidebar_starts_there_and_not_in_the_agents() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.press(&["hold-ok", "hold-home"])?;
        tv.0.wait_for_gone("id:send-to", SOON)?;
        assert_eq!(tv.says("zone")?, "Navigate Sidebar");
        Ok(())
    }

    #[test]
    fn the_command_lists_the_agents_over_whatever_is_open() -> Result<(), String> {
        for over in [None, Some("asks"), Some("glances"), Some("fills-the-window"), Some("navigates")] {
            let mut tv = Tv::start()?;
            if let Some(over) = over {
                tv.press(&[over])?;
            }
            assert!(tv.command()?, "{over:?}");
            tv.0.wait_for("text:Review with").map_err(|why| format!("{over:?}: {why}"))?;
            assert!(!tv.answers()?);
            tv.0.press_key("escape")?;
            tv.0.wait_for_gone("id:send-to", SOON)?;
            tv.0.press_char("x")?;
            tv.0.settle();
            assert_eq!(tv.says("draft")?, "x", "{over:?}: the Line has the keyboard again");
        }
        Ok(())
    }

    #[test]
    fn the_agents_keep_the_keyboard_when_glance_gives_it_back() -> Result<(), String> {
        let mut tv = Tv::start()?;
        tv.0.type_text("role:textbox", "Look here")?;
        tv.0.press_key(GLANCE)?;
        tv.0.settle();
        assert!(tv.command()?);
        tv.0.wait_for("text:Send to")?;
        tv.0.wait(Duration::from_millis(200))?;
        for (key, then) in [("down", "gemini"), ("up", "codex")] {
            tv.0.press_key(key)?;
            tv.0.settle();
            assert!(tv.chosen(then)?, "{key} should choose {then}");
        }
        tv.0.press_key("enter")?;
        tv.0.wait_for_gone("id:send-to", SOON)?;
        assert_eq!(tv.says("sent")?, "codex: Look here");
        Ok(())
    }

    #[test]
    fn the_command_is_offered_only_where_another_agent_can_be_asked() -> Result<(), String> {
        for (at, offered) in [
            (&["archives"][..], false),
            (&["in-side-chat"], false),
            (&["in-side-chat", "writes"], false),
            (&["no-agents"], false),
            (&["no-session"], false),
            (&["no-session", "writes"], true),
            (&["archives", "writes"], true),
        ] {
            let mut tv = Tv::start()?;
            tv.press(at)?;
            assert_eq!(tv.command()?, offered, "{at:?}");
            assert_eq!(tv.listed()?, offered, "{at:?}");
        }
        Ok(())
    }

    #[test]
    fn stepping_goes_round_at_either_end() {
        assert_eq!(stepped(0, -1, 3), 2);
        assert_eq!(stepped(2, 1, 3), 0);
        assert_eq!(stepped(0, 1, 0), 0);
    }

    #[test]
    fn a_review_says_what_to_look_at_most_only_when_told() {
        assert_eq!(review("  "), REVIEW);
        assert_eq!(review(" error handling "), format!("{REVIEW}\n\nFocus on: error handling"));
    }
}
