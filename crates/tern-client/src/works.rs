//! The Works and projects of one host, as a device has heard them on the `shell` subscription.

use tern_proto::{Device, Event, Project, Seq, WorkSummary};

/// What became of an event.
#[derive(Debug, PartialEq, Eq)]
pub enum Heard {
    /// The Works list changed.
    Works,
    /// The host's projects changed.
    Projects,
    /// The devices the host trusts changed, or one came or went.
    Devices(Vec<Device>),
    /// A snapshot: the Works and the projects are both as it says.
    Everything,
    /// The event was already known. Nothing changed.
    Stale,
    /// Events are missing before this one. Subscribe again from [`Works::cursor`].
    Gap,
}

/// The Works of one host, newest activity first, and how far the device has heard.
#[derive(Debug, Default)]
pub struct Works {
    list: Vec<WorkSummary>,
    projects: Vec<Project>,
    cursor: Option<Seq>,
}

impl Works {
    /// The Works, newest activity first.
    pub fn list(&self) -> &[WorkSummary] {
        &self.list
    }

    /// The host's projects, in the order they were added.
    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    /// The last event heard. A device subscribes with it to get only what came after.
    pub fn cursor(&self) -> Option<Seq> {
        self.cursor
    }

    /// Takes one event from the host.
    pub fn hear(&mut self, event: Event) -> Heard {
        let seq = event.seq();
        if let Event::Snapshot { works, projects, .. } = event {
            // A snapshot stands for everything up to its place, whatever was heard before.
            self.list = works;
            self.projects = projects;
            self.cursor = Some(seq);
            return Heard::Everything;
        }
        match self.cursor {
            Some(heard) if seq <= heard => return Heard::Stale,
            Some(heard) if seq != heard.next() => return Heard::Gap,
            // Nothing heard yet: only a snapshot can start the list.
            None => return Heard::Gap,
            Some(_) => {}
        }
        self.cursor = Some(seq);
        match event {
            Event::Work { work, .. } => {
                self.list.retain(|known| known.id != work.id);
                self.list.insert(0, *work);
                Heard::Works
            }
            Event::Gone { id, .. } => {
                self.list.retain(|known| known.id != id);
                Heard::Works
            }
            Event::Projects { projects, .. } => {
                self.projects = projects;
                Heard::Projects
            }
            Event::Devices { devices, .. } => Heard::Devices(devices),
            Event::Snapshot { .. } => unreachable!("handled above"),
        }
    }
}

#[cfg(test)]
mod tests {
    use tern_proto::{ProjectId, WorkId, WorkState};

    use super::*;

    fn snapshot(seq: u64, works: Vec<WorkSummary>) -> Event {
        Event::Snapshot { seq: Seq(seq), works, projects: Vec::new() }
    }

    fn work(id: &str, says: &str) -> WorkSummary {
        WorkSummary {
            id: WorkId(id.into()),
            title: format!("Work {id}"),
            projects: vec!["storefront".into()],
            state: WorkState::Running,
            says: says.into(),
            updated_ms: 0,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: String::new(),
            since_ms: 0,
        }
    }

    fn titles(works: &Works) -> Vec<&str> {
        works.list().iter().map(|work| work.id.0.as_str()).collect()
    }

    #[test]
    fn a_work_that_changes_moves_to_the_top() {
        let mut works = Works::default();
        works.hear(snapshot(4, vec![work("a", "one"), work("b", "two")]));
        assert_eq!(works.hear(Event::Work { seq: Seq(5), work: Box::new(work("b", "three")) }), Heard::Works);
        assert_eq!(titles(&works), ["b", "a"]);
        assert_eq!(works.list()[0].says, "three");
        assert_eq!(works.cursor(), Some(Seq(5)));
    }

    #[test]
    fn an_event_heard_twice_changes_nothing() {
        let mut works = Works::default();
        works.hear(snapshot(1, vec![work("a", "one")]));
        assert_eq!(works.hear(Event::Gone { seq: Seq(1), id: WorkId("a".into()) }), Heard::Stale);
        assert_eq!(titles(&works), ["a"]);
    }

    #[test]
    fn a_missing_event_is_a_gap_and_the_cursor_stays() {
        let mut works = Works::default();
        assert_eq!(works.hear(Event::Work { seq: Seq(1), work: Box::new(work("a", "one")) }), Heard::Gap);
        works.hear(snapshot(1, vec![]));
        assert_eq!(works.hear(Event::Work { seq: Seq(3), work: Box::new(work("a", "one")) }), Heard::Gap);
        assert_eq!(works.cursor(), Some(Seq(1)));
        assert!(works.list().is_empty());
    }

    #[test]
    fn a_snapshot_replaces_what_was_heard() {
        let mut works = Works::default();
        works.hear(snapshot(9, vec![work("a", "one")]));
        works.hear(snapshot(2, vec![work("z", "new host state")]));
        assert_eq!(titles(&works), ["z"]);
        assert_eq!(works.cursor(), Some(Seq(2)));
    }

    #[test]
    fn a_work_that_goes_leaves_the_list() {
        let mut works = Works::default();
        works.hear(snapshot(1, vec![work("a", "one"), work("b", "two")]));
        assert_eq!(works.hear(Event::Gone { seq: Seq(2), id: WorkId("a".into()) }), Heard::Works);
        assert_eq!(titles(&works), ["b"]);
    }

    #[test]
    fn projects_come_with_a_snapshot_and_change_as_a_list() {
        let mut works = Works::default();
        let project = |id: &str| Project {
            id: ProjectId(id.into()),
            name: id.into(),
            path: format!("/code/{id}"),
            repository: true,
        };
        let all = Event::Snapshot { seq: Seq(3), works: vec![work("a", "one")], projects: vec![project("p1")] };
        assert_eq!(works.hear(all), Heard::Everything);
        assert_eq!(works.projects().len(), 1);
        let more = Event::Projects { seq: Seq(4), projects: vec![project("p1"), project("p2")] };
        assert_eq!(works.hear(more), Heard::Projects);
        assert_eq!(works.projects()[1].name, "p2");
        assert_eq!(works.list().len(), 1);
        assert_eq!(works.cursor(), Some(Seq(4)));
    }
}
