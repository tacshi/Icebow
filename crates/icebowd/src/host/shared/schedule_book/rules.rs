//! What a schedule may say, whoever wrote it.

use anyhow::{Result, bail};
use icebow_proto::{Chosen, Gate, Memory, OnMiss, OnOverlap, Schedule, SchedulePolicy};

use super::clock;

/// How long what one says may be, in characters.
const LONGEST: usize = 20_000;
/// How long a schedule's optional short title may be, in characters.
const LONGEST_TITLE: usize = 120;
const LONGEST_GATE_COMMAND: usize = 2_000;
/// Maximum late-skip or runtime timeout window (24 hours), in minutes.
const MAX_POLICY_MINS: u16 = 1440;

/// `asked` tidied, or why it cannot be kept.
pub(in crate::host) fn checked(asked: Schedule) -> Result<Schedule> {
    let title = asked.title.trim().to_owned();
    if title.chars().count() > LONGEST_TITLE {
        bail!("That name is too long: a schedule name is {LONGEST_TITLE} characters at most.")
    }
    let text = asked.text.trim().to_owned();
    if text.is_empty() {
        bail!("Say what the agent should do.")
    }
    if text.chars().count() > LONGEST {
        bail!("That is too long: what a schedule says is {LONGEST} characters at most.")
    }
    // One that is off can wait for its project.
    if asked.needs_project() && !asked.paused {
        bail!("Choose a project to watch for new commits.");
    }
    validate_policy(&asked.policy)?;
    let agent = asked.agent.map(|it| it.trim().to_owned()).filter(|it| !it.is_empty());
    let chosen = normalize_chosen(agent.as_deref(), &asked.chosen)?;
    let (when, gate) = (clock::checked(&asked.when)?, normalize_gate(asked.gate.as_ref())?);
    Ok(Schedule { title, text, agent, chosen, when, gate, ..asked })
}

fn normalize_gate(gate: Option<&Gate>) -> Result<Option<Gate>> {
    match gate {
        None => Ok(None),
        Some(Gate::NewCommits) => Ok(Some(Gate::NewCommits)),
        Some(Gate::Command { run }) => {
            let trimmed = run.trim();
            if trimmed.is_empty() {
                bail!("Say what command to run for the check.");
            }
            if trimmed.chars().count() > LONGEST_GATE_COMMAND {
                bail!("That check command is too long: {LONGEST_GATE_COMMAND} characters at most.");
            }
            Ok(Some(Gate::Command { run: trimmed.to_owned() }))
        }
        Some(Gate::Unknown) => bail!("Update Icebow on this computer to use this schedule check."),
    }
}

fn validate_policy(policy: &SchedulePolicy) -> Result<()> {
    match policy.on_miss {
        OnMiss::RunOnce => {}
        OnMiss::SkipIfLate { mins } if (1..=MAX_POLICY_MINS).contains(&mins) => {}
        OnMiss::SkipIfLate { .. } => {
            bail!("Late skip window must be between 1 and {MAX_POLICY_MINS} minutes.")
        }
        OnMiss::Unknown => bail!("Update Icebow on this computer to use this schedule policy."),
    }
    if matches!(policy.on_overlap, OnOverlap::Unknown) {
        bail!("Update Icebow on this computer to use this overlap policy.");
    }
    if let Some(mins) = policy.max_mins
        && !(1..=MAX_POLICY_MINS).contains(&mins)
    {
        bail!("Time limit must be between 1 and {MAX_POLICY_MINS} minutes.");
    }
    if matches!(policy.memory, Memory::Unknown) {
        bail!("Update Icebow on this computer to use this schedule memory mode.");
    }
    Ok(())
}

fn normalize_chosen(agent: Option<&str>, chosen: &[Chosen]) -> Result<Vec<Chosen>> {
    if chosen.is_empty() {
        return Ok(Vec::new());
    }
    if agent.is_none() {
        bail!("Choose a specific agent to set model or effort options.");
    }
    let mut kept: Vec<Chosen> = Vec::with_capacity(chosen.len());
    for item in chosen {
        let id = item.id.trim();
        let value = item.value.trim();
        if id.is_empty() || value.is_empty() {
            bail!("Agent options need both an option id and a value.");
        }
        kept.retain(|existing| existing.id != id);
        kept.push(Chosen { id: id.to_owned(), value: value.to_owned() });
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use icebow_proto::ProjectId;

    use super::*;

    #[test]
    fn normalization_and_validation_enforce_schedule_invariants() {
        assert!(normalize_chosen(None, &[Chosen { id: "model".into(), value: "opus".into() }]).is_err());
        let deduped = normalize_chosen(
            Some("claude"),
            &[
                Chosen { id: "model".into(), value: "sonnet".into() },
                Chosen { id: " model ".into(), value: " opus ".into() },
            ],
        )
        .unwrap();
        assert_eq!(deduped, vec![Chosen { id: "model".into(), value: "opus".into() }]);

        assert!(normalize_gate(Some(&Gate::Command { run: "  ".into() })).is_err());
        assert!(normalize_gate(Some(&Gate::Command { run: "true".into() })).is_ok());
        assert!(normalize_gate(Some(&Gate::Unknown)).is_err());

        assert!(
            validate_policy(&SchedulePolicy { on_miss: OnMiss::SkipIfLate { mins: 0 }, ..Default::default() }).is_err()
        );
        assert!(
            validate_policy(&SchedulePolicy { on_miss: OnMiss::SkipIfLate { mins: 1441 }, ..Default::default() })
                .is_err()
        );
        assert!(
            validate_policy(&SchedulePolicy {
                on_ac_power: true,
                on_miss: OnMiss::SkipIfLate { mins: 30 },
                ..Default::default()
            })
            .is_ok()
        );
        assert!(validate_policy(&SchedulePolicy { on_miss: OnMiss::Unknown, ..Default::default() }).is_err());
        assert!(validate_policy(&SchedulePolicy { on_overlap: OnOverlap::Unknown, ..Default::default() }).is_err());
        assert!(validate_policy(&SchedulePolicy { max_mins: Some(0), ..Default::default() }).is_err());
        assert!(validate_policy(&SchedulePolicy { max_mins: Some(60), ..Default::default() }).is_ok());
        assert!(validate_policy(&SchedulePolicy { memory: Memory::Unknown, ..Default::default() }).is_err());
        assert!(
            validate_policy(&SchedulePolicy {
                quiet_when_clear: true,
                memory: Memory::LastSummary,
                ..Default::default()
            })
            .is_ok()
        );
    }

    #[test]
    fn one_waits_for_its_project_only_while_it_is_off() {
        let off = Schedule { text: "Review".into(), gate: Some(Gate::NewCommits), paused: true, ..Schedule::default() };
        assert!(checked(off.clone()).is_ok());
        let on = Schedule { paused: false, ..off };
        assert!(checked(on.clone()).is_err());
        assert!(checked(Schedule { projects: vec![ProjectId("p1".into())], ..on }).is_ok());
    }
}
