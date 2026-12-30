use icebow_proto::{Device, Event, Project, Seq, SessionSummary};

#[derive(Debug, PartialEq, Eq)]
pub enum Heard {
    Sessions,
    Projects,
    Devices(Vec<Device>),
    Everything,
    Stale,
    Gap,
}

#[derive(Debug, Default)]
pub struct Sessions {
    list: Vec<SessionSummary>,
    projects: Vec<Project>,
    cursor: Option<Seq>,
}

impl Sessions {
    pub fn list(&self) -> &[SessionSummary] {
        &self.list
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn cursor(&self) -> Option<Seq> {
        self.cursor
    }

    pub fn hear(&mut self, event: Event) -> Heard {
        let seq = event.seq();
        if let Event::Snapshot { sessions, projects, .. } = event {
            self.list = sessions;
            self.projects = projects;
            self.cursor = Some(seq);
            return Heard::Everything;
        }
        match self.cursor {
            Some(heard) if seq <= heard => return Heard::Stale,
            Some(heard) if seq != heard.next() => return Heard::Gap,
            None => return Heard::Gap,
            Some(_) => {}
        }
        self.cursor = Some(seq);
        match event {
            Event::Session { session, .. } => {
                self.list.retain(|known| known.id != session.id);
                self.list.insert(0, *session);
                Heard::Sessions
            }
            Event::Gone { id, .. } => {
                self.list.retain(|known| known.id != id);
                Heard::Sessions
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
    use icebow_proto::{ProjectId, SessionId, SessionState};

    use super::*;

    fn snapshot(seq: u64, sessions: Vec<SessionSummary>) -> Event {
        Event::Snapshot { seq: Seq(seq), sessions, projects: Vec::new() }
    }

    fn session(id: &str, says: &str) -> SessionSummary {
        SessionSummary {
            id: SessionId(id.into()),
            title: format!("Session {id}"),
            asked: None,
            projects: vec!["storefront".into()],
            state: SessionState::Running,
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
            agents: Vec::new(),
            since_ms: 0,
            turns: 1,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            moving: None,
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            team: None,
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            prepare_failure: None,
            git_work: None,
            schedule: None,
            project_paths: Vec::new(),
        }
    }

    fn titles(sessions: &Sessions) -> Vec<&str> {
        sessions.list().iter().map(|session| session.id.0.as_str()).collect()
    }

    #[test]
    fn a_session_that_changes_moves_to_the_top() {
        let mut sessions = Sessions::default();
        sessions.hear(snapshot(4, vec![session("a", "one"), session("b", "two")]));
        assert_eq!(
            sessions.hear(Event::Session { seq: Seq(5), session: Box::new(session("b", "three")) }),
            Heard::Sessions
        );
        assert_eq!(titles(&sessions), ["b", "a"]);
        assert_eq!(sessions.list()[0].says, "three");
        assert_eq!(sessions.cursor(), Some(Seq(5)));
    }

    #[test]
    fn an_event_heard_twice_changes_nothing() {
        let mut sessions = Sessions::default();
        sessions.hear(snapshot(1, vec![session("a", "one")]));
        assert_eq!(sessions.hear(Event::Gone { seq: Seq(1), id: SessionId("a".into()) }), Heard::Stale);
        assert_eq!(titles(&sessions), ["a"]);
    }

    #[test]
    fn a_missing_event_is_a_gap_and_the_cursor_stays() {
        let mut sessions = Sessions::default();
        assert_eq!(sessions.hear(Event::Session { seq: Seq(1), session: Box::new(session("a", "one")) }), Heard::Gap);
        sessions.hear(snapshot(1, vec![]));
        assert_eq!(sessions.hear(Event::Session { seq: Seq(3), session: Box::new(session("a", "one")) }), Heard::Gap);
        assert_eq!(sessions.cursor(), Some(Seq(1)));
        assert!(sessions.list().is_empty());
    }

    #[test]
    fn a_snapshot_replaces_what_was_heard() {
        let mut sessions = Sessions::default();
        sessions.hear(snapshot(9, vec![session("a", "one")]));
        sessions.hear(snapshot(2, vec![session("z", "new host state")]));
        assert_eq!(titles(&sessions), ["z"]);
        assert_eq!(sessions.cursor(), Some(Seq(2)));
    }

    #[test]
    fn a_session_that_goes_leaves_the_list() {
        let mut sessions = Sessions::default();
        sessions.hear(snapshot(1, vec![session("a", "one"), session("b", "two")]));
        assert_eq!(sessions.hear(Event::Gone { seq: Seq(2), id: SessionId("a".into()) }), Heard::Sessions);
        assert_eq!(titles(&sessions), ["b"]);
    }

    #[test]
    fn projects_come_with_a_snapshot_and_change_as_a_list() {
        let mut sessions = Sessions::default();
        let project = |id: &str| Project {
            id: ProjectId(id.into()),
            name: id.into(),
            path: format!("/code/{id}"),
            repository: true,
            branch: None,
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            logo: None,
            added_ms: 0,
            managed: false,
        };
        let all = Event::Snapshot { seq: Seq(3), sessions: vec![session("a", "one")], projects: vec![project("p1")] };
        assert_eq!(sessions.hear(all), Heard::Everything);
        assert_eq!(sessions.projects().len(), 1);
        let more = Event::Projects { seq: Seq(4), projects: vec![project("p1"), project("p2")] };
        assert_eq!(sessions.hear(more), Heard::Projects);
        assert_eq!(sessions.projects()[1].name, "p2");
        assert_eq!(sessions.list().len(), 1);
        assert_eq!(sessions.cursor(), Some(Seq(4)));
    }
}
