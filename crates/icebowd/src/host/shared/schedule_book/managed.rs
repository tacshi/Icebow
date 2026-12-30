//! The schedules plugins keep. A plugin says what one asks and when; whether it is on, its agent
//! and its project stay as the person has them.

use anyhow::{Result, bail};
use icebow_proto::{Schedule, ScheduleKeeper};

use super::{ScheduleBook, Settings, due_next, keep, kept, key, read, rules};

/// What becomes of the schedules that come with a plugin and were not there before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::host) enum Newcomers {
    /// They are on: the person saw them as they added the plugin.
    On,
    /// They are off until the person turns them on.
    Off,
    /// They are not kept yet, as the plugin is off.
    Wait,
}

/// The most that can come with a plugin, and how many it can keep before it can add no more itself.
pub(super) const MOST_OF_A_PLUGIN: usize = 20;

fn is_of(schedule: &Schedule, plugin: &str) -> bool {
    schedule.plugin.as_ref().is_some_and(|keeper| keeper.plugin == plugin)
}

fn id_of(keeper: &ScheduleKeeper) -> String {
    format!("{}:{}", keeper.plugin, keeper.key)
}

/// `written` by its plugin, with what the person chose and how it went from `before`. One that was
/// not there before begins on or off as `on` says.
fn merged(before: Option<Schedule>, written: Schedule, on: bool) -> Result<Schedule> {
    let Some(mut keeper) = written.plugin.clone() else { bail!("No plugin keeps this schedule.") };
    let was_new = before.as_ref().and_then(|before| before.plugin.as_ref()).map(|keeper| keeper.new);
    let mut schedule = match before {
        Some(before) => Schedule {
            next_ms: before.next_ms.filter(|_| before.when == written.when),
            begun_ms: before.begun_ms,
            session: before.session.clone(),
            missed: before.missed.clone(),
            recent: before.recent.clone(),
            fail_streak: before.fail_streak,
            ..written.with_choices_of(&before)
        },
        None => Schedule { paused: !on, ..written },
    };
    // One that cannot run yet waits for the person, who chooses its project and turns it on.
    schedule.paused |= schedule.needs_project();
    keeper.new = was_new.unwrap_or(schedule.paused);
    schedule = rules::checked(Schedule { id: id_of(&keeper), plugin: Some(keeper), ..schedule })?;
    if schedule.paused || schedule.next_ms.is_none() {
        schedule.next_ms = due_next(&schedule)?;
    }
    Ok(schedule)
}

/// Whether `one` and `other` do the same at the same times, whatever they are called.
fn do_the_same(one: &Schedule, other: &Schedule) -> bool {
    one.when == other.when
        && one.text == other.text
        && one.branching == other.branching
        && one.gate == other.gate
        && one.policy == other.policy
}

/// `before`, which a plugin keeps, with what the person chose of it in `asked`.
pub(super) fn chosen(before: &Schedule, asked: &Schedule) -> Result<Schedule> {
    if before.paused && !asked.paused && !do_the_same(before, asked) {
        bail!("The plugin has changed this schedule since. Look at what it does now before you turn it on.")
    }
    let mut chosen = before.with_choices_of(asked);
    // Without the project it watches it cannot stay on.
    chosen.paused |= !before.paused && chosen.needs_project();
    Ok(chosen)
}

/// Keeps `written`, and says whether that changed anything.
fn put(settings: &mut Settings<'_>, written: Schedule, on: bool) -> Result<bool> {
    let before = match &written.plugin {
        Some(keeper) => read(settings, &id_of(keeper))?,
        None => None,
    };
    let schedule = merged(before.clone(), written, on)?;
    let changed = before.as_ref() != Some(&schedule);
    if changed {
        keep(settings, &schedule)?;
    }
    Ok(changed)
}

impl ScheduleBook {
    /// Makes the schedules that come with `plugin` exactly `shipped`, and leaves those it added as
    /// it ran.
    pub(in crate::host) fn declare(&self, plugin: &str, shipped: Vec<Schedule>, newcomers: Newcomers) -> Result<()> {
        let (changed, dropped) = Settings::write(&self.shared, |s| {
            let ids: Vec<String> = shipped.iter().filter_map(|one| one.plugin.as_ref()).map(id_of).collect();
            let mut dropped = Vec::new();
            for one in kept(s)? {
                let came_with_it = one.plugin.as_ref().is_some_and(|keeper| keeper.shipped);
                if is_of(&one, plugin) && came_with_it && !ids.contains(&one.id) {
                    s.unset(&key(&one.id))?;
                    dropped.push(one.id);
                }
            }
            let mut changed = !dropped.is_empty();
            for written in shipped {
                let id = written.plugin.as_ref().map(id_of).unwrap_or_default();
                if newcomers != Newcomers::Wait || read(s, &id)?.is_some() {
                    changed |= put(s, written, newcomers == Newcomers::On)?;
                }
            }
            Ok((changed, dropped))
        })?;
        self.drop_history(&dropped);
        self.tell_if(changed);
        Ok(())
    }

    /// Keeps `written` for its running plugin: a new one off until the person turns it on, or in
    /// place of the one of its key. What the person turned on is what it did then, so one that is to
    /// do something else, or at other times, is off again until they have seen that.
    pub(super) fn add(&self, plugin: &str, written: Schedule) -> Result<Schedule> {
        let (schedule, changed) = Settings::write(&self.shared, |s| {
            let id = written.plugin.as_ref().map(id_of).unwrap_or_default();
            let of_plugin: Vec<Schedule> = kept(s)?.into_iter().filter(|one| is_of(one, plugin)).collect();
            let before = of_plugin.iter().find(|one| one.id == id);
            match before {
                Some(before) => changeable(before)?,
                None if of_plugin.len() >= MOST_OF_A_PLUGIN => {
                    bail!("A plugin can keep {MOST_OF_A_PLUGIN} schedules at most. Remove one first.")
                }
                None => {}
            }
            let changed = put(s, written, false)?;
            let Some(mut schedule) = read(s, &id)? else { bail!("The schedule was not kept.") };
            if before.is_some_and(|before| !before.paused && !do_the_same(before, &schedule)) {
                (schedule.paused, schedule.next_ms) = (true, None);
                if let Some(keeper) = &mut schedule.plugin {
                    keeper.new = true;
                }
                keep(s, &schedule)?;
            }
            Ok((schedule, changed))
        })?;
        self.tell_if(changed);
        Ok(schedule)
    }

    /// Removes the one `plugin` added as `name`, and says whether there was one.
    pub(in crate::host) fn cancel(&self, plugin: &str, name: &str) -> Result<bool> {
        let Some(one) = self.called(plugin, name)? else { return Ok(false) };
        changeable(&one)?;
        self.remove(&one.id)?;
        Ok(true)
    }

    /// What `plugin` keeps, the next first.
    pub(in crate::host) fn of(&self, plugin: &str) -> Result<Vec<Schedule>> {
        Ok(self.all()?.into_iter().filter(|one| is_of(one, plugin)).collect())
    }

    /// The one `plugin` calls `name`.
    pub(in crate::host) fn called(&self, plugin: &str, name: &str) -> Result<Option<Schedule>> {
        let is_called = |one: &Schedule| one.plugin.as_ref().is_some_and(|keeper| keeper.key == name);
        Ok(self.of(plugin)?.into_iter().find(is_called))
    }

    /// Removes all that `plugin` keeps, with its history.
    pub(in crate::host) fn forget(&self, plugin: &str) -> Result<()> {
        let dropped = Settings::write(&self.shared, |s| {
            let ids: Vec<String> = kept(s)?.into_iter().filter(|one| is_of(one, plugin)).map(|one| one.id).collect();
            for id in &ids {
                s.unset(&key(id))?;
            }
            Ok(ids)
        })?;
        self.drop_history(&dropped);
        self.tell_if(!dropped.is_empty());
        Ok(())
    }
}

/// Refuses what a running plugin asks of a schedule that comes with it: the next start would undo it.
fn changeable(schedule: &Schedule) -> Result<()> {
    match &schedule.plugin {
        Some(keeper) if keeper.shipped => {
            bail!("Schedule `{}` comes with the plugin: change it in `scheduled_sessions` of its manifest.", keeper.key)
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Gate, ProjectId, When};

    use super::*;
    use crate::host::shared::Shared;

    fn written(key: &str, shipped: bool) -> Schedule {
        Schedule {
            text: format!("Do {key}"),
            when: When::Clock { days: Vec::new(), hour: Some(9), minute: 0, every_hours: None, between: None },
            plugin: Some(ScheduleKeeper {
                plugin: "linear".into(),
                key: key.into(),
                name: "Linear".into(),
                shipped,
                ..ScheduleKeeper::default()
            }),
            ..Schedule::default()
        }
    }

    fn with_book(name: &str, test: impl FnOnce(&ScheduleBook)) {
        let home = std::env::temp_dir().join(format!("icebow-schedule-book-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        test(&ScheduleBook::new(Shared::open(&home).unwrap()));
        let _ = std::fs::remove_dir_all(&home);
    }

    fn is_new(schedule: &Schedule) -> bool {
        schedule.plugin.as_ref().unwrap().new
    }

    #[test]
    fn what_a_plugin_adds_later_is_off_until_the_person_turns_it_on() {
        with_book("arrival", |book| {
            book.declare("linear", vec![written("triage", true)], Newcomers::On).unwrap();
            let triage = book.one("linear:triage").unwrap();
            assert!(!triage.paused && triage.next_ms.is_some() && !is_new(&triage), "it came with the plugin");

            book.declare("linear", vec![written("triage", true), written("digest", true)], Newcomers::Off).unwrap();
            let digest = book.one("linear:digest").unwrap();
            assert!(digest.paused && digest.next_ms.is_none() && is_new(&digest), "an update brought it");
            assert_eq!(book.one("linear:triage").unwrap(), triage);

            let added = book.add("linear", written("report", false)).unwrap();
            assert!(added.paused && is_new(&added), "the plugin added it as it ran");
            assert!(book.add("linear", written("report", false)).unwrap().paused);

            book.save(Schedule { paused: false, ..added.clone() }).unwrap();
            let on = book.one(&added.id).unwrap();
            assert!(!on.paused && on.next_ms.is_some() && !is_new(&on));
            book.save(Schedule { paused: true, ..on }).unwrap();
            assert!(!is_new(&book.one(&added.id).unwrap()), "one turned off again is not new");
        });
    }

    #[test]
    fn a_plugin_changes_what_it_asks_and_the_person_keeps_what_they_chose() {
        with_book("choices", |book| {
            book.declare("linear", vec![written("triage", true)], Newcomers::On).unwrap();
            let before = book.one("linear:triage").unwrap();
            book.save(Schedule {
                text: "Something else".into(),
                plugin: None,
                agent: Some("codex-acp".into()),
                projects: vec![ProjectId("p1".into())],
                ..before.clone()
            })
            .unwrap();
            let chosen = book.one("linear:triage").unwrap();
            assert_eq!((chosen.text.as_str(), chosen.plugin.is_some()), ("Do triage", true));
            assert_eq!((chosen.agent.as_deref(), chosen.projects.len()), (Some("codex-acp"), 1));

            let changed = Schedule {
                text: "Triage it all".into(),
                agent: Some("claude-agent-acp".into()),
                when: When::Clock { days: Vec::new(), hour: Some(8), minute: 30, every_hours: None, between: None },
                ..written("triage", true)
            };
            book.declare("linear", vec![changed.clone()], Newcomers::Off).unwrap();
            let updated = book.one("linear:triage").unwrap();
            assert_eq!((updated.text.as_str(), &updated.when), ("Triage it all", &changed.when));
            assert_eq!((updated.agent, updated.projects, updated.paused), (chosen.agent, chosen.projects, false));
            assert_ne!(updated.next_ms, before.next_ms, "it is due when it says now");
        });
    }

    #[test]
    fn one_that_is_to_do_something_else_is_off_until_the_person_has_seen_it() {
        with_book("rewritten", |book| {
            let seen = book.add("linear", written("report", false)).unwrap();
            book.save(Schedule { paused: false, ..seen.clone() }).unwrap();

            let named = Schedule { title: "Report".into(), ..written("report", false) };
            assert!(!book.add("linear", named.clone()).unwrap().paused, "it does the same under another name");
            assert!(!book.add("linear", named.clone()).unwrap().paused);

            let hourly = When::Clock { days: Vec::new(), hour: None, minute: 0, every_hours: None, between: None };
            let otherwise = [
                Schedule { text: "Do something else".into(), ..named.clone() },
                Schedule { when: hourly, ..named.clone() },
                Schedule { gate: Some(Gate::NewCommits), ..named.clone() },
                Schedule { branching: Some(icebow_proto::Branching::Here), ..named.clone() },
                Schedule {
                    policy: icebow_proto::SchedulePolicy { max_mins: Some(5), ..Default::default() },
                    ..named.clone()
                },
            ];
            for other in otherwise {
                let before = book.add("linear", named.clone()).unwrap();
                book.save(Schedule { paused: false, ..before.clone() }).unwrap();
                let changed = book.add("linear", other).unwrap();
                assert!(changed.paused && changed.next_ms.is_none() && is_new(&changed), "{changed:?}");
                assert_eq!(book.one(&changed.id).unwrap(), changed);
                let why = book.save(Schedule { paused: false, ..before }).unwrap_err().to_string();
                assert!(why.contains("changed this schedule"), "what the person turns on is what they saw: {why}");
            }
        });
    }

    #[test]
    fn a_plugin_that_is_off_loses_what_an_update_drops_and_gains_nothing_yet() {
        with_book("resting", |book| {
            book.declare("linear", vec![written("triage", true), written("digest", true)], Newcomers::On).unwrap();
            let changed = Schedule { text: "Triage it all".into(), ..written("triage", true) };
            book.declare("linear", vec![changed, written("recap", true)], Newcomers::Wait).unwrap();
            let kept = book.of("linear").unwrap();
            assert_eq!(kept.iter().map(|one| one.text.as_str()).collect::<Vec<_>>(), ["Triage it all"]);
            assert!(!kept[0].paused, "an update the person took changes what it does");
        });
    }

    #[test]
    fn one_that_wants_a_project_waits_for_it() {
        with_book("project", |book| {
            let review = Schedule { gate: Some(Gate::NewCommits), ..written("review", true) };
            book.declare("linear", vec![review], Newcomers::On).unwrap();
            let kept = book.one("linear:review").unwrap();
            assert!(kept.paused && is_new(&kept));
            let on = Schedule { paused: false, ..kept };
            assert!(book.save(on.clone()).unwrap_err().to_string().contains("Choose a project"));
            book.save(Schedule { projects: vec![ProjectId("p1".into())], ..on }).unwrap();
            let watching = book.one("linear:review").unwrap();
            assert!(!watching.paused);

            book.save(Schedule { projects: Vec::new(), ..watching }).unwrap();
            let without = book.one("linear:review").unwrap();
            assert!(without.paused && without.next_ms.is_none() && !is_new(&without), "it is off without its project");
        });
    }

    #[test]
    fn a_plugin_reaches_only_what_it_keeps() {
        with_book("reach", |book| {
            book.save(Schedule { plugin: written("mine", false).plugin, ..written("mine", false) }).unwrap();
            let own = book.all().unwrap().remove(0);
            assert!(own.plugin.is_none(), "a client cannot say that a plugin keeps it");
            book.declare("linear", vec![written("triage", true)], Newcomers::On).unwrap();
            assert!(book.add("linear", written("triage", false)).unwrap_err().to_string().contains("comes with"));
            assert!(book.cancel("linear", "triage").is_err());
            assert!(!book.cancel("slack", "triage").unwrap());

            for at in 1..MOST_OF_A_PLUGIN {
                book.add("linear", written(&format!("n{at}"), false)).unwrap();
            }
            assert!(book.add("linear", written("one-more", false)).is_err());
            assert!(book.cancel("linear", "n1").unwrap());
            book.declare("linear", Vec::new(), Newcomers::Off).unwrap();
            assert_eq!(book.of("linear").unwrap().len(), MOST_OF_A_PLUGIN - 2, "those it added stay");
            book.forget("linear").unwrap();
            assert_eq!(book.all().unwrap(), vec![own]);
        });
    }
}
