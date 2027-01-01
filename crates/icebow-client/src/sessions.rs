use icebow_proto::{Device, Event, Project, Seq, SessionId, SessionSummary};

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

    pub fn get(&self, id: &SessionId) -> Option<&SessionSummary> {
        self.list.iter().find(|s| s.id == *id)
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
                if let Some(existing) = self.list.iter_mut().find(|known| known.id == session.id) {
                    *existing = *session;
                } else {
                    self.list.insert(0, *session);
                }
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
    fn existing_session_updates_in_place_without_flipping_order_and_new_inserts_first() {
        let mut sessions = Sessions::default();
        sessions.hear(snapshot(4, vec![session("a", "one"), session("b", "two")]));
        assert_eq!(
            sessions.hear(Event::Session { seq: Seq(5), session: Box::new(session("b", "three")) }),
            Heard::Sessions
        );
        assert_eq!(titles(&sessions), ["a", "b"]);
        assert_eq!(sessions.list()[1].says, "three");
        assert_eq!(sessions.get(&SessionId("b".into())).map(|s| s.says.as_str()), Some("three"));
        assert_eq!(
            sessions.hear(Event::Session { seq: Seq(6), session: Box::new(session("c", "brand new")) }),
            Heard::Sessions
        );
        assert_eq!(titles(&sessions), ["c", "a", "b"]);
        assert_eq!(sessions.cursor(), Some(Seq(6)));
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

    #[test]
    #[ignore]
    fn bench_sessions_hear_concurrent_streaming() {
        let initial: Vec<SessionSummary> = (0..200)
            .map(|i| {
                let mut s = session(&format!("w-{i:06x}"), "idle");
                s.updated_ms = 1_000_000 + i as u64;
                s
            })
            .collect();
        let mut sessions = Sessions::default();
        sessions.hear(snapshot(1, initial));

        let ticks = 2_000_u64;
        let mut prev_ids: Vec<SessionId> = sessions.list().iter().map(|s| s.id.clone()).collect();
        let mut order_flips = 0_usize;
        let mut emitted_items = 0_usize;
        let start = std::time::Instant::now();
        for i in 0..ticks {
            let target = if i % 2 == 0 { "w-000000" } else { "w-000001" };
            let target_id = SessionId(target.into());
            let mut s = session(target, &format!("Streaming token {i}"));
            s.updated_ms = 2_000_000 + i;
            let _ = sessions.hear(Event::Session { seq: Seq(2 + i), session: Box::new(s) });
            if sessions.list().iter().zip(prev_ids.iter()).any(|(cur, prev)| cur.id != *prev) {
                order_flips += 1;
                prev_ids = sessions.list().iter().map(|x| x.id.clone()).collect();
            }
            if sessions.get(&target_id).is_some() {
                emitted_items += 1;
            }
        }
        let elapsed = start.elapsed();
        eprintln!(
            "BENCH sessions_hear_concurrent_streaming: {ticks} ticks x 200 sessions = {:?} (order_flips={order_flips}, emitted_items={emitted_items})",
            elapsed
        );
        assert_eq!(order_flips, 0, "concurrent streaming must keep session order stable");
    }
}
