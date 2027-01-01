//! The `move_session` tool: a team's lead has one of its teammates go on at another computer.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_client::{Client, Link, SubscribeMode, Update};
use icebow_proto::{
    Call, Choice, ChoiceKind, HostId, MoveAct, MoveStage, Request, SessionId, SessionMove, SessionSummary, TeamMember,
    session_error::ensure_sentence,
};
use tokio::{sync::mpsc, time::Instant};

use super::{
    ALWAYS, NO, Place, YES, chosen, follow,
    job::{door_for, rule_of},
    place,
};
use crate::host::Host;

/// How long the computer it is on has to say whether it can move, which asks the other one first. It is
/// waited for no longer than the lead wants to wait, and what it says later is only logged.
const BEGINS: Duration = Duration::from_secs(75);
/// How often the board is looked at until it has a teammate where that went.
const LOOKS: Duration = Duration::from_millis(200);
const USUAL: u64 = 50;
const LONGEST: u64 = 120;

static ASKED: AtomicU64 = AtomicU64::new(1);

/// How a lead wants a teammate to move.
#[derive(Debug, Clone, Default)]
pub(crate) struct Asked {
    pub computer: String,
    pub agent: Option<String>,
    pub now: bool,
    pub left_out: bool,
}

/// Where a teammate is that its team knows on `on`: without one, here.
fn place_of(host: &Host, on: Option<&HostId>, called: &str) -> Result<Place> {
    let Some(on) = on else { return Ok(Place::Here) };
    let there = host.computers().into_iter().find(|computer| computer.id == *on);
    there.map(Place::There).with_context(|| format!("It is on {called}, which is not paired with this computer."))
}

/// What other computers know the one at `place` by, this one too, and the person's name for it.
fn known_as(host: &Host, place: &Place) -> Result<(HostId, String)> {
    match place {
        Place::Here => {
            let own = icebow_link::own_host(host.home()).context("No other computer is paired with this one.")?;
            Ok((own, host.name().unwrap_or_else(|| "this computer".to_owned())))
        }
        Place::There(there) => Ok((there.id.clone(), there.name.clone())),
    }
}

/// How far the move of a teammate got.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stands {
    /// The computer it is on said nothing of it yet.
    Unheard,
    Waits,
    OnItsWay,
    There,
    Stayed(String),
    CalledOff,
}

impl Stands {
    /// What `now` says of a move to `to`, for a session that said `before` of moves until it was asked.
    fn of(now: Option<&SessionMove>, before: Option<&SessionMove>, to: &HostId, heard: bool) -> Self {
        let Some(moving) = now.filter(|moving| moving.host == *to) else {
            return if heard { Self::CalledOff } else { Self::Unheard };
        };
        match moving.stage {
            MoveStage::Left => Self::There,
            MoveStage::Waits => Self::Waits,
            _ if moving.under_way() => Self::OnItsWay,
            _ if now == before => Self::Unheard,
            MoveStage::Stayed => Self::Stayed(moving.why.clone().unwrap_or_else(|| "It did not say why.".to_owned())),
            _ => Self::Unheard,
        }
    }

    fn is_over(&self) -> bool {
        matches!(self, Self::There | Self::Stayed(_) | Self::CalledOff)
    }
}

/// What the person is asked of the move of `known`, called `title`, as it was `asked`: all that is not as
/// it was before, and what goes along that could be a secret, which is allowed for that one time only.
fn request(known: &TeamMember, title: &str, from: &str, to: &str, asked: &Asked) -> Request {
    let choice = |id: &str, name: String, kind| Choice { id: id.to_owned(), name, kind };
    let when =
        if asked.now { "Its turn is stopped for that, and goes on there." } else { "It moves once its turn ends." };
    let mut what = format!("It is on {from} now, and stays in its team. {when}");
    let is_its_own =
        |agent: &&String| [&known.agent_id, &known.agent_name].iter().any(|own| own.eq_ignore_ascii_case(agent));
    if let Some(agent) = asked.agent.as_ref().filter(|agent| !is_its_own(agent)) {
        let before = if known.agent_name.is_empty() { &known.agent_id } else { &known.agent_name };
        what.push_str(&format!(" It goes on there with {} in place of {before}.", super::brief(agent)));
    }
    let mut choices = vec![choice(YES, "Yes".to_owned(), ChoiceKind::AllowOnce)];
    if asked.left_out {
        what.push_str(" The files git leaves out come along too, such as .env files with passwords and keys.");
    } else {
        let always = format!("Yes, and let team leads here move teammates to {to} without asking you");
        choices.push(choice(ALWAYS, always, ChoiceKind::AllowAlways));
    }
    choices.push(choice(NO, "No".to_owned(), ChoiceKind::RejectOnce));
    Request {
        id: format!("move-{}", ASKED.fetch_add(1, Ordering::Relaxed)),
        title: format!("Move \u{201c}{title}\u{201d} to {to}?"),
        what: Some(what),
        choices,
        plan: None,
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
        url: None,
    }
}

/// A teammate on the computer it is on, as it moves from there.
struct Mover {
    member: SessionId,
    on: Arc<Client>,
    /// The name of that computer.
    at: String,
    updates: mpsc::UnboundedReceiver<Update>,
    sessions: Vec<SessionSummary>,
    /// The computer it is to go on at.
    to: HostId,
    /// What was said of moves until this one was asked for.
    before: Option<SessionMove>,
}

impl Mover {
    async fn reached(host: &Host, member: &SessionId, at: (&Place, &str), to: &HostId) -> Result<Self> {
        let (heard, mut updates) = mpsc::unbounded_channel();
        let mode = SubscribeMode::Light { session: Some(member.clone()) };
        let on = Client::connect_with(door_for(host, at.0), mode, move |update| drop(heard.send(update)));
        let (sessions, ..) = follow::reached(at.1, &on, false, false, &mut updates).await?;
        let (member, at, to) = (member.clone(), at.1.to_owned(), to.clone());
        let it = Self { member, on: Arc::new(on), at, updates, sessions, to, before: None };
        if it.session().is_none() {
            bail!("{} has no session {} any more. Read the board to see where it is.", it.at, it.member.0)
        }
        match it.moving() {
            Some(moving) if moving.is_copy() && moving.host != it.to => bail!(
                "It went on from {} at {}, and your board does not have it there yet. Try again in a moment.",
                it.at,
                moving.computer
            ),
            _ => Ok(it),
        }
    }

    fn session(&self) -> Option<&SessionSummary> {
        self.sessions.iter().find(|session| session.id == self.member)
    }

    fn moving(&self) -> Option<&SessionMove> {
        self.session()?.moving.as_ref()
    }

    /// Whether it moves there already, as soon as it is to for `now`, or is there.
    fn goes_already(&self, now: bool) -> bool {
        self.moving().is_some_and(|moving| {
            let goes = moving.under_way() || moving.is_copy() || (moving.stage == MoveStage::Waits && !now);
            goes && moving.host == self.to
        })
    }

    /// Has it move, as `asked`, and says whether the computer it is on said by `until` that it does. That
    /// one refuses what cannot be, and is not left before it answered: the person allowed it once.
    async fn begins(&mut self, asked: Asked, until: Instant) -> Result<bool> {
        while let Ok(update) = self.updates.try_recv() {
            if let Update::Sessions(sessions) = update {
                self.sessions = sessions;
            }
        }
        self.before = self.moving().cloned();
        let Asked { agent, now, left_out, .. } = asked;
        let act = MoveAct::Begin { to: self.to.clone(), agent, now, left_out };
        let (on, call) = (Arc::clone(&self.on), Call::Move { session: self.member.clone(), act });
        let member = self.member.clone();
        let mut asks = tokio::spawn(async move {
            let answer = on.asker().answer(call, BEGINS).await;
            answer.inspect_err(|why| crate::host_log!("{} cannot move: {why}", member.0))
        });
        let Ok(answer) = tokio::time::timeout_at(until, &mut asks).await else { return Ok(false) };
        answer?.map_err(|why| anyhow!("It cannot move: {why}"))?;
        Ok(true)
    }

    /// Waits until its move is over, but not past `until`.
    async fn followed(&mut self, until: Instant) -> Result<Stands> {
        let mut heard = false;
        loop {
            let stands = Stands::of(self.moving(), self.before.as_ref(), &self.to, heard);
            heard |= stands != Stands::Unheard;
            if stands.is_over() {
                return Ok(stands);
            }
            let Ok(update) = tokio::time::timeout_at(until, self.updates.recv()).await else { return Ok(stands) };
            match update.with_context(|| format!("The connection to {} went.", self.at))? {
                Update::Sessions(sessions) => self.sessions = sessions,
                Update::Link(Link::Unpaired) => {
                    bail!("{} no longer shares its sessions with this computer.", self.at)
                }
                _ => {}
            }
        }
    }
}

/// Waits until the team of `lead` has `member` at `to`, without one here, but not past `until`. Says
/// whether it does.
async fn is_known_at(
    host: &Host,
    lead: &SessionId,
    member: &SessionId,
    to: Option<&HostId>,
    until: Instant,
) -> Result<bool> {
    loop {
        if host.teammate_to_move(lead, member)?.host.as_ref() == to {
            return Ok(true);
        }
        if Instant::now() >= until {
            return Ok(false);
        }
        tokio::time::sleep_until(until.min(Instant::now() + LOOKS)).await;
    }
}

/// Has the teammate `member` of `lead` move, and says how far that got within `wait` seconds.
pub(crate) async fn move_member(
    host: &Host,
    lead: &SessionId,
    member: &SessionId,
    asked: Asked,
    wait: u64,
) -> Result<String> {
    let wait = if wait == 0 { USUAL } else { wait.min(LONGEST) };
    let until = Instant::now() + Duration::from_secs(wait);
    if !host.attended(lead) {
        bail!("Only the agent of a session that is running can have a teammate move.")
    }
    let known = host.teammate_to_move(lead, member)?;
    if asked.computer.trim().is_empty() {
        bail!("Name the `computer` it is to go on at, as list_computers has it.")
    }
    let there = place(host.name().as_deref(), host.computers(), &asked.computer)?;
    let at = place_of(host, known.host.as_ref(), &known.computer)?;
    let ((to, name), (on, from)) = (known_as(host, &there)?, known_as(host, &at)?);
    let title = if known.title.trim().is_empty() { member.0.clone() } else { super::brief(&known.title) };
    if on == to {
        return Ok(format!("\u{201c}{title}\u{201d} is on {name} already."));
    }

    let reached = tokio::time::timeout_at(until, Mover::reached(host, member, (&at, &from), &to)).await;
    let Ok(reached) = reached else {
        bail!("{from} did not answer within {wait} seconds, so \u{201c}{title}\u{201d} was not asked to move.")
    };
    let mut mover = reached?;
    if !mover.goes_already(asked.now) {
        let rule = rule_of(&there);
        if asked.left_out || !host.moves_unasked(&rule) {
            let asks = request(&known, &title, &from, &name, &asked);
            let left = until.saturating_duration_since(Instant::now()).as_secs().max(1);
            match chosen(host, lead, asks, left, "It stays where it is.").await? {
                Ok(choice) if choice == ALWAYS => host.set_moves_unasked(&rule, true)?,
                Ok(_) => {}
                Err(why) => return Ok(why),
            }
        }
        if !mover.begins(asked, until).await? {
            return Ok(format!(
                "{from} was asked to move \u{201c}{title}\u{201d} to {name}, and did not say within {wait} seconds \
                 whether it can. Call move_session again to see what became of that."
            ));
        }
        host.step(lead, &format!("Moving \u{201c}{title}\u{201d} to {name}"));
    }

    Ok(match mover.followed(until).await? {
        Stands::There => {
            host.step(lead, &format!("\u{201c}{title}\u{201d} goes on at {name}"));
            let to = matches!(there, Place::There(_)).then_some(&to);
            match is_known_at(host, lead, member, to, until).await? {
                true => format!(
                    "\u{201c}{title}\u{201d} goes on at {name} now, as {} still and in your team: messages, mentions \
                     and its tasks reach it there.",
                    member.0
                ),
                false => format!(
                    "\u{201c}{title}\u{201d} goes on at {name}, but your board does not have it there yet. Until then, \
                     messages, mentions and its tasks do not reach it. Icebow keeps telling the board by itself: call \
                     move_session again to wait for that."
                ),
            }
        }
        Stands::Waits => format!(
            "\u{201c}{title}\u{201d} moves to {name} by itself once its turn ends. Call move_session again to wait for \
             that, or with `now` to stop its turn and have it go on there."
        ),
        Stands::OnItsWay | Stands::Unheard => format!(
            "\u{201c}{title}\u{201d} is on its way to {name}, and goes on there by itself. Call move_session again to \
             wait for that."
        ),
        Stands::Stayed(why) => bail!("\u{201c}{title}\u{201d} stayed on {from}. {}", ensure_sentence(&why)),
        Stands::CalledOff => bail!("The move was called off: \u{201c}{title}\u{201d} stays on {from}."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moving(stage: MoveStage, to: &str) -> SessionMove {
        let why = (stage == MoveStage::Stayed).then(|| "The disk is full.".to_owned());
        let (host, computer) = (HostId(to.into()), to.to_owned());
        SessionMove { stage, host, computer, agent: String::new(), sent: 0, total: 0, why, at_ms: 1 }
    }

    #[test]
    fn a_move_is_followed_from_when_it_is_first_heard_of() {
        let to = HostId("pc".into());
        let of = |now: Option<&SessionMove>, before: Option<&SessionMove>, heard| Stands::of(now, before, &to, heard);
        let came = moving(MoveStage::Came, "pc");
        assert_eq!(of(None, None, false), Stands::Unheard);
        assert_eq!(of(Some(&came), Some(&came), false), Stands::Unheard, "where it came from once is no news");
        assert_eq!(of(Some(&moving(MoveStage::Waits, "pc")), None, false), Stands::Waits);
        for stage in [MoveStage::Fetching, MoveStage::Packing, MoveStage::Sending, MoveStage::Starting] {
            assert_eq!(of(Some(&moving(stage, "pc")), None, true), Stands::OnItsWay);
        }
        assert_eq!(of(Some(&moving(MoveStage::Left, "pc")), None, true), Stands::There);
        assert_eq!(of(None, None, true), Stands::CalledOff);
        assert_eq!(of(Some(&moving(MoveStage::Packing, "mac")), None, true), Stands::CalledOff);
        let stayed = moving(MoveStage::Stayed, "pc");
        assert_eq!(of(Some(&stayed), Some(&stayed), false), Stands::Unheard, "an earlier one that stayed");
        assert_eq!(of(Some(&stayed), None, true), Stands::Stayed("The disk is full.".into()));
    }

    #[test]
    fn the_person_is_asked_where_to_when_and_all_that_is_out_of_the_usual() {
        let known = TeamMember {
            agent_id: "claude-agent-acp".into(),
            agent_name: "Claude Code".into(),
            ..serde_json::from_value(serde_json::json!({ "session": "w-1mate0", "title": "Fix the login" })).unwrap()
        };
        let asks = |asked: Asked| request(&known, "Fix the login", "RockyMac", "ROCKYPC", &asked);
        let kinds = |of: &Request| of.choices.iter().map(|choice| choice.id.clone()).collect::<Vec<_>>();
        let plain = asks(Asked::default());
        assert_eq!(plain.title, "Move \u{201c}Fix the login\u{201d} to ROCKYPC?");
        let usual = "It is on RockyMac now, and stays in its team. It moves once its turn ends.";
        assert_eq!((plain.what.as_deref(), kinds(&plain)), (Some(usual), [YES, ALWAYS, NO].map(str::to_owned).into()));
        for own in ["claude-agent-acp", "claude code"] {
            assert_eq!(asks(Asked { agent: Some(own.into()), ..Asked::default() }).what.as_deref(), Some(usual));
        }

        let another = asks(Asked { agent: Some("codex-acp".into()), now: true, ..Asked::default() }).what.unwrap();
        assert!(another.contains("Its turn is stopped for that"), "{another}");
        assert!(another.ends_with(" It goes on there with codex-acp in place of Claude Code."), "{another}");

        // What may hold a secret is allowed once, and never from then on.
        let secrets = asks(Asked { left_out: true, ..Asked::default() });
        assert!(secrets.what.as_deref().unwrap().contains(" such as .env files"), "{secrets:?}");
        assert_eq!(kinds(&secrets), [YES, NO]);
    }
}
