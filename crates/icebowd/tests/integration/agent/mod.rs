use crate::common;

mod asking;
mod worktrees;

use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};

use common::{Person, connected, device, home, host, host_with, host_with_agent, scripted_agent, sessions_when, until};
use icebow_client::{By, Client, Step, Update};
use icebow_proto::{
    Call, ChoiceKind, Project, Quote, Request, SessionId, SessionState, SessionSummary, StepStatus, TaskState,
};

fn real(path: &Path) -> PathBuf {
    let path = path.canonicalize().unwrap();
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

fn folder(home: &Path, name: &str, repository: bool) -> PathBuf {
    let folder = home.join("code").join(name);
    std::fs::create_dir_all(if repository { folder.join(".git") } else { folder.clone() }).unwrap();
    real(&folder)
}

fn projects_when(updates: &Receiver<Update>, done: impl Fn(&[Project]) -> bool) -> Vec<Project> {
    until(updates, |update| match update {
        Update::Projects(projects) if done(projects) => Some(projects.clone()),
        _ => None,
    })
}

fn refused(updates: &Receiver<Update>) -> String {
    until(updates, |update| match update {
        Update::Refused(why) | Update::AnswerRefused { why, .. } => Some(why.clone()),
        _ => None,
    })
}

fn ended(updates: &Receiver<Update>, session: &SessionId, state: SessionState) -> SessionSummary {
    sessions_when(updates, |sessions| sessions.iter().any(|known| known.id == *session && known.state == state))
        .into_iter()
        .find(|known| known.id == *session)
        .unwrap()
}

fn offered(updates: &Receiver<Update>, session: &SessionId) -> String {
    until(updates, |update| match update {
        Update::Sessions(sessions) => {
            sessions.iter().find(|known| known.id == *session).and_then(|known| known.next.clone())
        }
        _ => None,
    })
}

fn started(updates: &Receiver<Update>) -> SessionId {
    until(updates, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    })
}

fn message(updates: &Receiver<Update>) -> String {
    until(updates, |update| match update {
        Update::Message { text, .. } => Some(text.clone()),
        _ => None,
    })
}

fn steps_when(updates: &Receiver<Update>, done: impl Fn(&[Step]) -> bool) -> Vec<Step> {
    until(updates, |update| match update {
        Update::Steps { steps, .. } if done(steps) => Some(steps.clone()),
        _ => None,
    })
}

fn bench(name: &str) -> (PathBuf, icebowd::Running, Client, Receiver<Update>, Project) {
    let home = home(name);
    let host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    (home, host, device, updates, project)
}

fn bench_v2(name: &str) -> (PathBuf, icebowd::Running, Client, Receiver<Update>, Project) {
    let home = home(name);
    let host = host_with(&home, [scripted_agent(), vec!["--v2".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    (home, host, device, updates, project)
}

fn steps_of(updates: &Receiver<Update>, session: &SessionId, done: impl Fn(&[Step]) -> bool) -> Vec<Step> {
    until(updates, |update| match update {
        Update::Steps { session: of, steps } if of == session && done(steps) => Some(steps.clone()),
        _ => None,
    })
}

fn answer_of(updates: &Receiver<Update>, session: &SessionId, says: &str) -> String {
    until(updates, |update| match update {
        Update::Message { session: of, text, .. } if of == session && text.contains(says) => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn a_session_forks_from_before_a_message_or_goes_back_to_it_and_the_agent_forgets_what_was_taken_out() {
    let (_home, _host, device, updates, storefront) = bench("back");
    device.send("First", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    assert!(ended(&updates, &session, SessionState::Done).forks);
    assert!(device.send("Second", &[], Some(&session), None));
    let pointed = |steps: &[Step]| steps.iter().any(|step| step.by == By::Person && step.point.is_some());
    let steps = steps_of(&updates, &session, pointed);
    let second = steps.iter().find(|step| step.by == By::Person).unwrap();
    let point = second.point.clone().unwrap();
    assert_eq!(second.text, "Second");
    assert!(point.fork && point.rewind, "{point:?}");
    let said = second.seq;
    ended(&updates, &session, SessionState::Done);

    assert!(device.ask(Call::Fork { session: session.clone(), before: Some(said) }));
    let mut fork_id: Option<SessionId> = None;
    let mut latest: Vec<SessionSummary> = Vec::new();
    let (fork, forked) = until(&updates, |update| {
        match update {
            Update::Started(fork) => fork_id = Some(fork.clone()),
            Update::Refused(why) => panic!("the fork was refused: {why}"),
            Update::Sessions(sessions) => latest = sessions.clone(),
            _ => {}
        }
        let id = fork_id.as_ref()?;
        latest.iter().find(|known| known.id == *id).cloned().map(|summary| (id.clone(), summary))
    });
    assert_eq!((forked.title.as_str(), forked.state, forked.forks), ("First", SessionState::Done, true));
    let copied = steps_of(&updates, &fork, |steps| steps.iter().any(|step| step.by == By::Answer));
    assert!(copied.iter().all(|step| step.by != By::Person), "only what came before Second: {copied:?}");
    assert!(device.send("What do you remember?", &[], Some(&fork), None));
    let full = answer_of(&updates, &fork, "You said: What do you remember?");
    assert!(full.contains("Remembered: First\n"), "{full}");

    let instead = icebow_proto::Saying { text: "What do you remember now?".into(), ..icebow_proto::Saying::default() };
    assert!(device.ask(Call::Rewind { session: session.clone(), to: said, then: Some(instead), files: false }));
    let full = answer_of(&updates, &session, "You said: What do you remember now?");
    assert!(full.contains("Remembered: First\n"), "Second was taken out: {full}");
    let now = steps_of(&updates, &session, |steps| steps.iter().any(|step| step.text == "What do you remember now?"));
    assert!(now.iter().all(|step| step.text != "Second"), "{now:?}");
}

#[test]
fn an_acp_v2_session_goes_back_to_before_a_message_or_forks_there_but_not_at_its_first() {
    let (home, _host, device, updates, storefront) = bench_v2("v2-back");
    device.send("First", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    assert!(ended(&updates, &session, SessionState::Done).forks);
    assert!(device.send("Second", &[], Some(&session), None));
    ended(&updates, &session, SessionState::Done);
    let (reader, heard) = common::device(&home);
    connected(&heard);
    assert!(reader.watch(&session));
    let steps = steps_of(&heard, &session, |steps| {
        steps.iter().any(|step| step.by == By::Answer && step.text.contains("Handled: Second"))
    });
    let said: Vec<_> = steps.iter().filter(|step| step.by == By::Person).collect();
    let points: Vec<_> = said
        .iter()
        .map(|step| (step.text.as_str(), step.point.as_ref().map(|point| (point.fork, point.rewind))))
        .collect();
    assert_eq!(points, [("Second", Some((true, true)))], "the first leaves nothing to go back to");

    let instead = icebow_proto::Saying { text: "Third".into(), ..icebow_proto::Saying::default() };
    assert!(device.ask(Call::Rewind { session: session.clone(), to: said[0].seq, then: Some(instead), files: false }));
    answer_of(&updates, &session, "Handled: Third");
    let kept = steps_of(&heard, &session, |steps| {
        steps.iter().any(|step| step.by == By::Answer && step.text.contains("Handled: Third"))
    });
    let said: Vec<_> = kept.iter().filter(|step| step.by == By::Person).collect();
    assert_eq!(said.iter().map(|step| step.text.as_str()).collect::<Vec<_>>(), ["Third"]);
    assert!(said[0].point.is_some());

    let remembers = |before: Option<u64>| {
        assert!(device.ask(Call::Fork { session: session.clone(), before }));
        let fork = started(&updates);
        assert!(device.send("Still there?", &[], Some(&fork), None));
        answer_of(&updates, &fork, "Handled: Still there?")
    };
    let whole = remembers(None);
    assert!(whole.contains("(remembered: First, Third)"), "Second was taken out: {whole}");
    let cut = remembers(Some(said[0].seq));
    assert!(cut.contains("(remembered: First)"), "only what came before Third: {cut}");
}

/// What is heard of what was said: taken, or not sent and why.
fn fate(updates: &Receiver<Update>) -> (icebow_client::Said, Option<String>) {
    until(updates, |update| match update {
        Update::Taken(said) => Some((*said, None)),
        Update::Unsent { said, why } => Some((*said, Some(why.clone()))),
        Update::Refused(why) => panic!("what was said is heard as not sent, not as refused: {why}"),
        _ => None,
    })
}

#[test]
fn what_is_said_is_heard_as_taken_or_as_not_sent_with_why_even_when_the_connection_goes_first() {
    let (home, _host, device, updates, storefront) = bench("said");
    let saying = |text: &str| icebow_proto::Saying { text: text.into(), ..icebow_proto::Saying::default() };
    let first = icebow_proto::Saying { projects: vec![storefront.id.clone()], ..saying("First") };
    let said = device.say(Call::Send(first)).unwrap();
    assert_eq!(fate(&updates), (said, None));
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);

    let gone = home.join("desk").join("gone.txt").to_string_lossy().into_owned();
    let attached = icebow_proto::Saying { session: Some(session.clone()), files: vec![gone], ..saying("Read this") };
    let said = device.say(Call::Send(attached)).unwrap();
    let (unsent, why) = fate(&updates);
    assert_eq!(unsent, said);
    assert!(why.as_deref().is_some_and(|why| why.ends_with("gone.txt is not there to attach.")), "{why:?}");

    assert!(device.send("Second", &[], Some(&session), None));
    let pointed = |steps: &[Step]| steps.iter().any(|step| step.by == By::Person && step.point.is_some());
    let to = steps_of(&updates, &session, pointed).into_iter().find(|step| step.point.is_some()).unwrap().seq;
    ended(&updates, &session, SessionState::Done);
    let gate = Path::new(&storefront.path).join("hold-rewind");
    std::fs::write(&gate, "").unwrap();
    let instead = Call::Rewind { session: session.clone(), to, then: Some(saying("Instead")), files: false };
    let said = device.say(instead).unwrap();
    common::eventually(|| gate.with_file_name("rewind-received").is_file().then_some(()));
    device.close();
    let lost = fate(&updates);
    std::fs::remove_file(&gate).unwrap();
    assert_eq!(lost, (said, Some("The connection to the host was lost before it answered.".to_owned())));
}

#[test]
fn a_second_device_cannot_replace_a_pending_rewind() {
    let (home, _host, device, updates, project) = bench("concurrent-rewind");
    device.send("First", std::slice::from_ref(&project.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    device.send("Second", &[], Some(&session), None);
    let steps = steps_of(&updates, &session, |s| s.iter().any(|s| s.point.is_some()));
    let to = steps.iter().find(|s| s.point.is_some()).unwrap().seq;
    ended(&updates, &session, SessionState::Done);

    let gate = Path::new(&project.path).join("hold-rewind");
    std::fs::write(&gate, "").unwrap();
    let rewind = Call::Rewind { session: session.clone(), to, then: None, files: false };
    std::thread::scope(|scope| {
        let first = scope.spawn(|| icebow_client::ask_once(&home, rewind.clone()));
        let received = gate.with_file_name("rewind-received");
        common::eventually(|| received.is_file().then_some(()));
        let second = icebow_client::ask_once(&home, rewind.clone()).unwrap_err();
        assert!(second.contains("already going back"), "{second}");
        let followup =
            icebow_proto::Saying { session: Some(session.clone()), text: "Another turn".into(), ..Default::default() };
        let refused = icebow_client::ask_once(&home, Call::Send(followup)).unwrap_err();
        assert!(refused.contains("going back"), "{refused}");
        std::fs::remove_file(&gate).unwrap();
        first.join().unwrap().unwrap();
    });
    device.send("What do you remember now?", &[], Some(&session), None);
    let answer = answer_of(&updates, &session, "Remembered:");
    assert!(answer.contains("Remembered: First\n"), "{answer}");
}

#[test]
fn going_back_to_a_message_puts_the_files_back_too_when_asked() {
    let home = home("files-back");
    let repo = folder(&home, "storefront", false);
    let git = |args: &[&str]| {
        let who = ["-c", "user.name=Ada", "-c", "user.email=ada@example.com"];
        assert!(
            std::process::Command::new("git").arg("-C").arg(&repo).args(who).args(args).status().unwrap().success()
        );
    };
    git(&["init", "--quiet"]);
    git(&["commit", "--quiet", "--allow-empty", "-m", "first"]);
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(repo.to_str().unwrap()));
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    device.send("note this", std::slice::from_ref(&project.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    let own = home.join("worktrees").join(&session.0).join("storefront");
    let at = if own.is_dir() { own } else { repo.clone() };
    let notes = || std::fs::read_to_string(at.join("notes.txt")).unwrap();
    let was = notes();
    device.send("note that", &[], Some(&session), None);
    let steps = steps_of(&updates, &session, |s| s.iter().any(|s| s.text == "note that" && s.point.is_some()));
    let to = steps.iter().find(|s| s.text == "note that").unwrap().seq;
    ended(&updates, &session, SessionState::Done);
    assert_ne!(notes(), was);
    std::fs::write(at.join("mine.txt"), "written meanwhile").unwrap();

    let back = |files| Call::Rewind { session: session.clone(), to, then: None, files };
    let answer = icebow_client::ask_once(&home, back(true)).unwrap();
    assert_eq!(answer["files"], 1, "{answer}");
    assert_eq!(notes(), was);
    assert!(at.join("mine.txt").is_file(), "what the session did not change stays");
    device.send("What do you remember now?", &[], Some(&session), None);
    let answer = answer_of(&updates, &session, "Remembered:");
    assert!(!answer.contains("note that"), "{answer}");
}

#[test]
fn a_picture_codex_views_by_its_path_is_kept_and_shown_in_the_session() {
    let (home, _host, device, updates, storefront) = bench("viewed");
    device.send("Please view the image", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let pictured = |steps: &[Step]| steps.iter().any(|step| step.by == By::Picture);
    let steps = steps_of(&updates, &session, pictured);
    let picture = steps.iter().find(|step| step.by == By::Picture).unwrap();
    assert_eq!(picture.text, "viewed.png");
    assert_eq!(picture.files.first().map(|file| file.bytes), Some(68), "kept whole, as the agent saw it");
    let looked_by = picture.detail.as_ref().map(|detail| detail.id.clone()).expect("the step that looked at it");
    assert!(
        steps.iter().any(|step| step.by == By::Agent && step.detail.as_ref().is_some_and(|d| d.id == looked_by)),
        "{steps:?}"
    );
    ended(&updates, &session, SessionState::Done);
    let expected = std::fs::read(std::path::Path::new(&storefront.path).join("viewed.png")).unwrap();
    let mut source = session;
    for _ in 0..2 {
        assert!(device.ask(Call::Fork { session: source, before: None }));
        source = started(&updates);
        let steps = steps_of(&updates, &source, pictured);
        let file = &steps.iter().find(|s| s.by == By::Picture).unwrap().files[0];
        let reply = icebow_client::ask_once(&home, Call::Attached { session: source.clone() }).unwrap();
        let path = icebow_client::save(
            reply["from"].as_str().unwrap(),
            &icebow_client::asked_by(file),
            &home.join("downloads"),
        )
        .unwrap();
        assert_eq!(std::fs::read(path).unwrap(), expected);
    }
}

#[test]
fn a_picture_sent_to_one_session_shows_in_another_that_looked_at_it_and_in_no_other() {
    let (home, _host, device, updates, storefront) = bench("looked-at");
    let (shot, expected) = (home.join("Pasted image.png"), b"\x89PNG\r\n\x1a\nas the person pasted it");
    std::fs::write(&shot, expected).unwrap();
    assert!(device.send_with("Look at this", None, &[&shot.to_string_lossy()], &[]));
    let lead = started(&updates);
    ended(&updates, &lead, SessionState::Done);
    let along =
        |session: &SessionId| icebow_client::ask_once(&home, Call::Attached { session: session.clone() }).unwrap();
    let at = along(&lead)["attached"][0]["at"].as_str().unwrap().to_owned();
    let kept = home.join("attached").join(at).join("Pasted image.png");

    let look = format!("Please view the image at {}", kept.display());
    device.send(&look, std::slice::from_ref(&storefront.id), None, None);
    let reviewer = started(&updates);
    let steps = steps_of(&updates, &reviewer, |steps| steps.iter().any(|step| step.by == By::Picture));
    let file = &steps.iter().find(|step| step.by == By::Picture).unwrap().files[0];
    ended(&updates, &reviewer, SessionState::Done);
    device.send("Look around", std::slice::from_ref(&storefront.id), None, None);
    let other = started(&updates);
    ended(&updates, &other, SessionState::Done);

    let loads = |session: &SessionId| {
        let reply = along(session);
        assert_eq!(reply["attached"], serde_json::json!([]), "nothing was sent with its own messages");
        icebow_client::save(reply["from"].as_str().unwrap(), &icebow_client::asked_by(file), &home.join("downloads"))
    };
    assert_eq!(std::fs::read(loads(&reviewer).unwrap()).unwrap(), expected);
    assert!(loads(&other).is_err());
}

#[test]
fn a_picture_the_answer_shows_from_a_file_is_kept_so_that_any_device_loads_it_and_a_fork_still_does() {
    let (home, _host, device, updates, storefront) = bench("shows");
    device.send("Please show me the picture", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let answer = answer_of(&updates, &session, "Shown");
    assert!(answer.contains("![The shot](icebow:shown/shot.png)"), "{answer}");
    ended(&updates, &session, SessionState::Done);
    let file = Path::new(&storefront.path).join("shot.png");
    let expected = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    let origin = session.clone();
    let mut source = session;
    for fork in [false, true] {
        if fork {
            assert!(device.ask(Call::Fork { session: source, before: None }));
            source = started(&updates);
        }
        let (reader, heard) = common::device(&home);
        connected(&heard);
        assert!(reader.watch(&source));
        let steps = steps_of(&heard, &source, |steps| steps.iter().any(|step| step.by == By::Answer));
        let answer = &steps.iter().find(|step| step.by == By::Answer).unwrap().text;
        let mut shown = None;
        icebow_proto::change_pictures(answer, |address| {
            shown = icebow_proto::HandedFile::from_words(address);
            None
        });
        let shown = shown.unwrap_or_else(|| panic!("the answer shows a kept picture: {answer}"));
        assert_eq!(shown.at, if fork { format!("shown-{}", origin.0) } else { "shown".to_owned() }, "{answer}");
        let reply = icebow_client::ask_once(&home, Call::Attached { session: source.clone() }).unwrap();
        let from = reply["from"].as_str().unwrap();
        let path = icebow_client::save(from, &icebow_client::asked_by(&shown), &home.join("downloads")).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), expected, "kept as shown, though the file is gone");
    }
}

#[test]
fn a_folder_becomes_a_project_and_can_be_forgotten() {
    let home = home("projects");
    let _host = host(&home, 5);
    let (device, updates) = device(&home);
    connected(&updates);
    let web = folder(&home, "web", true);
    device.add_project(web.to_str().unwrap());
    let one = projects_when(&updates, |projects| projects.len() == 1);
    assert_eq!((one[0].name.as_str(), one[0].path.as_str(), one[0].repository), ("web", web.to_str().unwrap(), true));
    device.add_project(web.to_str().unwrap());
    assert_eq!(refused(&updates), "That folder is already a project.");
    device.add_project(web.join(".git").to_str().unwrap());
    assert!(refused(&updates).contains("version-control metadata (.git)"));
    std::fs::write(home.join("note.txt"), "x").unwrap();
    device.add_project(home.join("note.txt").to_str().unwrap());
    assert!(refused(&updates).ends_with("is a file. A project is a folder."));
    device.add_project(home.join("gone").to_str().unwrap());
    assert!(refused(&updates).starts_with("There is no folder at"));
    std::fs::create_dir_all(home.join("clients/web")).unwrap();
    device.add_project(home.join("clients/web").to_str().unwrap());
    let two = projects_when(&updates, |projects| projects.len() == 2);
    assert_eq!((two[1].name.as_str(), two[1].repository), ("web (clients)", false));
    let (_late, late_updates) = common::device(&home);
    assert_eq!(projects_when(&late_updates, |projects| !projects.is_empty()), two);
    device.remove_project(&two[0].id);
    let left = projects_when(&updates, |projects| projects.len() == 1);
    assert_eq!(left[0].name, "web (clients)");
    assert!(web.join(".git").is_dir());
    device.remove_project(&two[0].id);
    assert_eq!(refused(&updates), "That project is not on this host.");
}

#[test]
fn an_agent_works_in_the_sessions_project_and_its_steps_are_the_sessions() {
    let (home, _host, device, updates, storefront) = bench("agent");
    device.add_project(folder(&home, "storefront-web", true).to_str().unwrap());
    let web = projects_when(&updates, |projects| projects.len() == 2).remove(1);
    device.send("What is in here?", &[storefront.id.clone(), web.id.clone()], None, None);
    let session = started(&updates);
    let steps = steps_when(&updates, |steps| steps.len() == 5);
    let said: Vec<&str> = steps.iter().map(|step| step.text.as_str()).collect();
    assert_eq!(said, ["I'll look around first.", "", "Look at the folder", "Read README.md", "Run ls"]);
    let whose: Vec<icebow_client::By> = steps.iter().map(|step| step.by).collect();
    let (words, todos, did) = (icebow_client::By::AgentSaid, icebow_client::By::Todos, icebow_client::By::Agent);
    assert_eq!(whose, [words, todos, did, did, did]);
    let going = icebow_proto::Todo { text: "Look at the folder".into(), state: icebow_proto::TodoState::Going };
    assert_eq!(steps[1].todos, [going]);
    let full = message(&updates);
    assert!(full.starts_with("**Looked.** This is turn 1 of a new session, in `storefront` with 1 more."), "{full}");
    assert!(full.ends_with("You said: What is in here?"), "{full}");
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.says, "Looked. This is turn 1 of a new session, in storefront with 1 more.");
    assert_eq!(done.projects, ["storefront", "storefront-web"]);
    assert_eq!(offered(&updates, &session), "Show me the largest file");
}

#[test]
fn a_session_takes_the_name_its_agent_gives_it() {
    let (_home, _host, device, updates, storefront) = bench("named");
    device.send(
        "Look into why the totals are off, call it Tax totals",
        std::slice::from_ref(&storefront.id),
        None,
        None,
    );
    let session = started(&updates);
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.title, "Tax totals");
    assert!(device.send("And the rounding?", &[], Some(&session), None));
    until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 2") => Some(()),
        _ => None,
    });
    assert_eq!(ended(&updates, &session, SessionState::Done).title, "Tax totals");
}

#[test]
fn saying_more_continues_the_session_in_the_same_agent_session() {
    let (_home, _host, device, updates, storefront) = bench("more");
    device.send("First", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    assert!(device.send("And then?", &[], Some(&session), None));
    let steps = steps_when(&updates, |steps| steps.iter().any(|step| step.by == By::Person));
    assert_eq!(steps.last().map(|step| step.text.as_str()), Some("And then?"));
    let full = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 2") => Some(text.clone()),
        _ => None,
    });
    assert!(full.contains("turn 2 of a new session") && full.ends_with("You said: And then?"), "{full}");
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.title, "First");
    assert_eq!(done.projects, ["storefront"]);
    assert_eq!(offered(&updates, &session), "Show me the largest file");
    device.send("slow", &[], Some(&session), None);
    assert_eq!(ended(&updates, &session, SessionState::Running).next, None);
    device.send("Too soon", &[], Some(&session), None);
    let heard = until(&updates, |update| match update {
        Update::Message { session: of, text, .. } if *of == session && text.contains("Heard while working") => {
            Some(text.clone())
        }
        _ => None,
    });
    assert!(heard.ends_with("Heard while working: Too soon"), "{heard}");
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.held.is_empty(), "what is said while it works goes into the turn at once");
    assert_eq!(done.turns, 3);
}

#[test]
fn antigravity_hears_what_is_said_while_it_works_as_a_prompt_and_its_words_so_far_are_a_note_not_its_answer() {
    let home = home("antigravity-steer");
    let _host = host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    device.send("Work steadily", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    until(&updates, |update| match update {
        Update::Saying { session: of, text } if *of == session && text.contains("Waiting") => Some(()),
        _ => None,
    });
    assert!(device.send("Too soon", &[], Some(&session), None));
    let heard = answer_of(&updates, &session, "Heard while working");
    assert!(heard.ends_with("Heard while working: Too soon"), "{heard}");
    assert!(!heard.contains("Waiting"), "its words before the message are not its answer: {heard}");
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.held.is_empty(), "what is said while it works goes into the turn at once");
    assert_eq!(done.turns, 1);
    let (reader, heard) = common::device(&home);
    connected(&heard);
    assert!(reader.watch(&session));
    let steps = steps_of(&heard, &session, |steps| steps.iter().any(|step| step.by == By::Answer));
    let at = |by: By, text: &str| steps.iter().position(|step| step.by == by && step.text.contains(text));
    let (before, said, answer) =
        (at(By::AgentSaid, "Waiting for it"), at(By::Person, "Too soon"), at(By::Answer, "Carried on"));
    assert!(before.is_some() && said.is_some() && before < said && said < answer, "{steps:?}");
    assert_eq!(done.next, None);
    device.send("What do you remember?", &[], Some(&session), None);
    let next = answer_of(&updates, &session, "Remembered:");
    assert!(next.contains("turn 2 of a new session"), "Icebow asked it something of its own: {next}");
}

#[test]
fn antigravity_keeps_planning_from_turn_to_turn() {
    let home = home("antigravity-plan");
    let _host = host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    device.send("Look around", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    assert!(device.does(Call::Prefer { session: session.clone(), option: "mode".into(), value: "plan".into() }));
    sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && !known.chosen.is_empty()));
    device.send("Check the notes", &[], Some(&session), None);
    let done = ended(&updates, &session, SessionState::Done);
    assert!(
        done.chosen.iter().any(|choice| choice.id == "mode" && choice.value == "plan"),
        "expected mode=plan, got {:?}",
        done.chosen
    );
    device.send("What mode are we in?", &[], Some(&session), None);
    let reply = answer_of(&updates, &session, "mode plan");
    assert!(reply.contains("mode plan"), "it left plan mode: {reply}");
    assert!(reply.contains("turn 3 of a new session"), "{reply}");
}

#[test]
fn a_message_while_antigravity_works_on_its_own_reaches_it_at_once() {
    let home = home("antigravity-steer-on-its-own");
    let _host = host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    device.send("Run on its own", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    until(&updates, |update| match update {
        Update::Saying { session: of, text } if *of == session && text.contains("Still capturing on my own") => {
            Some(())
        }
        _ => None,
    });
    assert!(device.send("Stop waiting", &[], Some(&session), None));
    let heard = answer_of(&updates, &session, "Looked.");
    assert!(heard.contains("Looked."), "{heard}");
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.held.is_empty(), "what is said while working on its own is sent right away, not held");
}

#[test]
fn antigravity_confirms_model_on_new_session_and_recovers_from_missing_plan_model() {
    let home = home("antigravity-plan-model");
    let _host = host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // Fresh Antigravity session explicitly confirms its model even when currentValue already matches.
    device.send("confirm model", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let reply = answer_of(&updates, &session, "Model set calls:");
    assert_eq!(reply, "Model set calls: 1 (default)");
    ended(&updates, &session, SessionState::Done);

    // One-shot automatic retry when executor fails with `plan model not specified`.
    device.send("missing plan model once", std::slice::from_ref(&storefront.id), None, None);
    let recovered = started(&updates);
    let reply = answer_of(&updates, &recovered, "Recovered");
    assert_eq!(reply, "Recovered after model re-apply.");
    ended(&updates, &recovered, SessionState::Done);

    // Persistent `plan model not specified` after one retry stops as a failed turn instead of Done.
    device.send("missing plan model always", std::slice::from_ref(&storefront.id), None, None);
    let failed = started(&updates);
    let stopped = ended(&updates, &failed, SessionState::Stopped);
    assert!(stopped.says.contains("plan model not specified"), "got: {}", stopped.says);
    assert!(stopped.says.contains("Antigravity"), "expected specific error message, got: {}", stopped.says);
}

#[test]
fn antigravity_missing_plan_model_with_no_loaded_models_explains_network_or_region_cause() {
    let home = home("antigravity-no-models");
    let _host =
        host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned(), "--no-models".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    device.send("missing plan model always", std::slice::from_ref(&storefront.id), None, None);
    let failed = started(&updates);
    let stopped = ended(&updates, &failed, SessionState::Stopped);
    assert!(stopped.says.contains("loaded no available models"), "got: {}", stopped.says);
    assert!(stopped.says.contains("proxy/VPN region"), "got: {}", stopped.says);
    assert!(stopped.says.contains("plan model not specified"), "got: {}", stopped.says);
}

#[test]
fn antigravity_recycles_process_and_retries_on_unknown_model_key() {
    let home = home("antigravity-unknown-model-key");
    let _host = host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // Pre-step `failed to construct executor: unknown model key ...: model not found`:
    // recycles the poisoned process, resumes the session, re-applies model & mode, and retries.
    device.send("confirm model", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let _ = answer_of(&updates, &session, "Model set calls:");
    ended(&updates, &session, SessionState::Done);

    assert!(device.does(Call::Prefer { session: session.clone(), option: "model".into(), value: "large".into() }));
    assert!(device.does(Call::Prefer { session: session.clone(), option: "mode".into(), value: "auto".into() }));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| {
            known.id == session
                && known.chosen.iter().any(|c| c.id == "model" && c.value == "large")
                && known.chosen.iter().any(|c| c.id == "mode" && c.value == "auto")
        })
    });
    device.send("unknown model key once", &[], Some(&session), None);
    let reply = answer_of(&updates, &session, "Recovered on fresh process");
    assert_eq!(reply, "Recovered on fresh process (model=large, mode=auto, sets=1).");
    ended(&updates, &session, SessionState::Done);

    // Mid-turn `agent executor error: generating and executing: unknown model key ...` after steps:
    // recycles the process on a freshly created session, resumes it, and continues where it stopped.
    device.send("unknown model key mid turn once", std::slice::from_ref(&storefront.id), None, None);
    let mid_turn = started(&updates);
    let reply = answer_of(&updates, &mid_turn, "Continued mid-turn on fresh process");
    assert_eq!(reply, "Continued mid-turn on fresh process (model=default, mode=ask, sets=1).");
    ended(&updates, &mid_turn, SessionState::Done);

    // Persistent `unknown model key` stops cleanly after one recycle instead of looping.
    device.send("unknown model key always", std::slice::from_ref(&storefront.id), None, None);
    let failed = started(&updates);
    let stopped = ended(&updates, &failed, SessionState::Stopped);
    assert!(stopped.says.contains("MODEL_PLACEHOLDER_M427"), "got: {}", stopped.says);
    assert!(stopped.says.contains("no longer recognizes the selected model"), "got: {}", stopped.says);

    // Mid-turn `⚠ agent executor error: ... Service Unavailable` (e.g. VPN drop) is treated as a
    // retryable turn failure instead of a completed reply, and recovers automatically once VPN returns.
    device.send("vpn down mid turn once", std::slice::from_ref(&storefront.id), None, None);
    let recovered = started(&updates);
    let reply = answer_of(&updates, &recovered, "Recovered after VPN came back.");
    assert_eq!(reply, "Recovered after VPN came back.");
    ended(&updates, &recovered, SessionState::Done);

    // Persistent `Service Unavailable` exhausts retries and leaves a clean, URL-free stopped summary.
    device.send("vpn down always", std::slice::from_ref(&storefront.id), None, None);
    let offline = started(&updates);
    let stopped = sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == offline && s.gave_up()))
        .into_iter()
        .find(|s| s.id == offline)
        .expect("offline session summary");
    assert_eq!(stopped.state, SessionState::Stopped);
    assert!(stopped.says.contains("Service Unavailable"), "got: {}", stopped.says);
    assert!(stopped.says.contains("VPN"), "got: {}", stopped.says);
    assert!(!stopped.says.contains("https://"), "raw URL must not leak: {}", stopped.says);
    assert!(!stopped.says.contains('\u{26a0}'), "raw warning glyph must not leak: {}", stopped.says);
}

#[test]
fn what_the_agent_writes_reaches_a_watching_device_as_it_writes_and_then_whole() {
    let (_home, _host, device, updates, storefront) = bench("saying");
    device.send("ponder this", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let mut heard: Vec<String> = Vec::new();
    let mut busy: Vec<Option<String>> = Vec::new();
    let whole = until(&updates, |update| match update {
        Update::Saying { session: of, text } if *of == session => {
            heard.push(text.clone());
            None
        }
        Update::Busy { session: of, text } if *of == session => {
            busy.push(text.clone());
            None
        }
        Update::Message { session: of, text, .. } if *of == session => Some(text.clone()),
        _ => None,
    });
    assert_eq!(whole, "Thinking it over, one word at a time. Done pondering.");
    assert!(busy.contains(&Some("Writing\u{2026}".to_owned())), "{busy:?}");
    assert_eq!(busy.last(), Some(&None), "{busy:?}");
    assert!(heard.len() >= 2, "{heard:?}");
    assert!(heard.windows(2).all(|two| two[1].starts_with(&two[0]) && two[1].len() > two[0].len()), "{heard:?}");
    assert!(heard.iter().all(|so_far| whole.starts_with(so_far.as_str())), "{heard:?}");
    ended(&updates, &session, SessionState::Done);
}

#[test]
fn an_agent_summing_up_a_long_agent_session_says_so_in_the_session() {
    let (_home, _host, device, updates, storefront) = bench("sumup");
    device.send("A lengthy one", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let steps = steps_when(&updates, |steps| {
        steps.len() == 6
            && steps.iter().any(|step| {
                step.by == By::Compacted
                    && step.compacted.as_ref().is_some_and(|c| {
                        c.status == icebow_proto::CompactionStatus::Completed && c.after_tokens == Some(31_000)
                    })
            })
    });
    let said: Vec<&str> = steps.iter().map(|step| step.text.as_str()).collect();
    assert_eq!(
        said,
        [
            "Compacted \u{00b7} 168k \u{2192} 31k",
            "I'll look around first.",
            "",
            "Look at the folder",
            "Read README.md",
            "Run ls"
        ]
    );
    let compacted = steps[0].compacted.as_ref().unwrap();
    assert_eq!(compacted.before_tokens, Some(168_000));
    assert_eq!(compacted.after_tokens, Some(31_000));
    assert_eq!(compacted.summary, "The person asked for a lengthy thing.");
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.says.starts_with("Looked."), "{}", done.says);
    let usage = done.context_usage.expect("usage_update should be persisted on SessionSummary");
    assert_eq!(usage.used, 31_000);
    assert_eq!(usage.size, 200_000);
    assert_eq!(usage.cost_micro, Some(60_000));
    assert_eq!(usage.currency.as_deref(), Some("USD"));
}

fn busy_of(updates: &Receiver<Update>, session: &SessionId) -> Option<String> {
    until(updates, |update| match update {
        Update::Busy { session: of, text } if of == session => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn what_icebows_own_tool_is_busy_with_reaches_devices_watching_now_or_later_and_ends_with_the_turn() {
    let (home, _host, device, updates, storefront) = bench("busy");
    device.send("A slow one", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    steps_when(&updates, |steps| steps.iter().any(|step| step.text == "Run sleep 600"));
    let working = "Working in another session\u{2026}".to_owned();
    let tell = Call::Busy { session: session.clone(), text: Some(working.clone()), call: None };
    icebow_client::ask_once(&home, tell).unwrap();
    until(&updates, |update| match update {
        Update::Busy { session: of, text: Some(text) } if *of == session && *text == working => Some(()),
        _ => None,
    });
    let (later, later_updates) = common::device(&home);
    connected(&later_updates);
    later.ask(Call::Watch { session: session.clone(), cursor: None });
    assert_eq!(busy_of(&later_updates, &session), Some(working));
    device.stop(&session);
    let (mut stopped, mut idle) = (false, false);
    until(&updates, |update| {
        match update {
            Update::Busy { session: of, text: None } if *of == session => idle = true,
            Update::Sessions(all) => {
                stopped |= all.iter().any(|known| known.id == session && known.state == SessionState::Stopped);
            }
            _ => {}
        }
        (stopped && idle).then_some(())
    });
    let (back, back_updates) = common::device(&home);
    connected(&back_updates);
    back.ask(Call::Watch { session: session.clone(), cursor: None });
    assert_eq!(busy_of(&back_updates, &session), None);
}

#[test]
fn stopping_ends_the_turn_and_the_session_can_go_on() {
    let (_home, _host, device, updates, storefront) = bench("halt");
    device.send("A slow one", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    steps_when(&updates, |steps| steps.iter().any(|step| step.text == "Run sleep 600"));
    device.stop(&session);
    assert_eq!(ended(&updates, &session, SessionState::Stopped).says, "Stopped by you.");
    device.send("Go on", &[], Some(&session), None);
    let full = until(&updates, |update| match update {
        Update::Message { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert!(full.contains("turn 2 of a new session"), "{full}");
    ended(&updates, &session, SessionState::Done);
}

#[test]
fn a_session_goes_on_after_the_host_restarts_by_picking_its_agent_session_up() {
    let (home, first, device, updates, storefront) = bench("resume");
    device.send("Before the restart", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    drop(first);
    let _second = host_with_agent(&home);
    connected(&updates);
    device.send("After the restart", &[], Some(&session), None);
    let full = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("After the restart") => Some(text.clone()),
        _ => None,
    });
    assert!(full.contains("turn 1 of a session picked up again, in `storefront`"), "{full}");
}

#[test]
fn a_session_picked_up_again_keeps_the_mode_chosen_for_it_though_its_agent_does_not_say_its_options() {
    let (home, first, device, updates, storefront) = bench("resume-mode");
    device.send("Before the restart", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    assert!(device.does(Call::Prefer { session: session.clone(), option: "mode".into(), value: "auto".into() }));
    sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && !known.chosen.is_empty()));
    drop(first);
    let _second = host_with_agent(&home);
    connected(&updates);
    device.send("After the restart", &[], Some(&session), None);
    let again = answer_of(&updates, &session, "After the restart");
    assert!(again.ends_with("Set to: model default, mode auto."), "{again}");
    ended(&updates, &session, SessionState::Done);
    device.send("And once more", &[], Some(&session), None);
    let more = answer_of(&updates, &session, "And once more");
    assert!(more.ends_with("Set to: model default, mode auto."), "{more}");
}

#[test]
fn an_agent_that_cannot_start_or_goes_is_said_in_the_session() {
    let (home, host, device, updates, storefront) = bench("fail");
    device.send("crash", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    assert_eq!(ended(&updates, &session, SessionState::Stopped).says, "The agent stopped unexpectedly.");
    drop(host);
    let missing = Some(vec!["no-such-agent-program".to_owned()]);
    let _host = icebowd::start(icebowd::Config {
        home,
        pace: std::time::Duration::ZERO,
        agent: missing,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    connected(&updates);
    device.send("Anything", &[], None, None);
    let mut missing_id: Option<SessionId> = None;
    let mut latest: Vec<SessionSummary> = Vec::new();
    let says = until(&updates, |update| {
        match update {
            Update::Started(id) => missing_id = Some(id.clone()),
            Update::Sessions(sessions) => latest = sessions.clone(),
            _ => {}
        }
        let id = missing_id.as_ref()?;
        latest.iter().find(|s| s.id == *id && s.state == SessionState::Stopped).map(|s| s.says.clone())
    });
    assert!(says.starts_with("`no-such-agent-program` could not be started"), "{says}");
}

fn session_when(
    updates: &Receiver<Update>,
    session: &SessionId,
    done: impl Fn(&SessionSummary) -> bool,
) -> SessionSummary {
    sessions_when(updates, |sessions| sessions.iter().any(|known| known.id == *session && done(known)))
        .into_iter()
        .find(|known| known.id == *session)
        .unwrap()
}

#[test]
fn a_turn_whose_agent_goes_is_retried_where_it_stopped() {
    let (home, _host, device, updates, storefront) = bench("retry-gone");
    device.send("Build it, then crash", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let waits = session_when(&updates, &session, SessionSummary::retrying);
    assert_eq!(waits.says, "The agent stopped unexpectedly.");
    let recovery = waits.recovery.expect("a retry waits");
    assert_eq!((recovery.turn, recovery.attempts, recovery.limit), (1, 0, 2));
    let retried = session_when(&updates, &session, |known| {
        known.turns == 2 && known.recovery.as_ref().is_some_and(|recovery| recovery.attempts == 1)
    });
    assert!(!retried.retrying() && retried.recovering());
    let answer = answer_of(&updates, &session, "your previous turn stopped before it finished");
    assert!(answer.contains("(The agent stopped unexpectedly)"), "{answer}");
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.recovery, None, "a turn that ends well ends the recovery");
    let (reader, read) = common::device(&home);
    connected(&read);
    assert!(reader.watch(&session));
    steps_of(&read, &session, |steps| steps.iter().any(|step| step.text == "Retrying where it stopped (1 of 2)"));
}

#[test]
fn a_turn_that_keeps_failing_is_left_to_the_person_once_its_retries_are_spent() {
    let (_home, _host, device, updates, storefront) = bench("retry-spent");
    device.send("Overloaded? fail always", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let left = session_when(&updates, &session, SessionSummary::gave_up);
    let recovery = left.recovery.expect("Icebow stopped retrying");
    assert_eq!((recovery.turn, recovery.attempts, left.turns), (1, 2, 3));
    assert!(recovery.why.contains("Overloaded"), "{}", recovery.why);
    device.send("Try once more", &[], Some(&session), None);
    let again = session_when(&updates, &session, |known| known.retrying() && known.turns == 4);
    let recovery = again.recovery.expect("what the person said starts a recovery of its own");
    assert_eq!((recovery.turn, recovery.attempts), (4, 0));
}

#[test]
fn a_turn_the_host_stopping_cut_off_goes_on_by_itself_once_the_host_is_back() {
    let (home, first, device, updates, storefront) = bench("retry-restart");
    device.send("Go slow", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Running);
    drop(first);
    let _second = host_with_agent(&home);
    connected(&updates);
    let done = session_when(&updates, &session, |known| known.state == SessionState::Done && known.turns == 2);
    assert_eq!(done.recovery, None);
    let (reader, read) = common::device(&home);
    connected(&read);
    assert!(reader.watch(&session));
    steps_of(&read, &session, |steps| {
        steps.iter().any(|step| step.text.contains("(Interrupted: the host stopped while this was running)"))
    });
}

#[test]
fn a_retried_turn_keeps_files_changed_and_delivered_before_it_crashed() {
    let home = home("retry-evidence");
    let _host = host_with_agent(&home);
    let (device, updates) = common::device(&home);
    connected(&updates);
    let repo = home.join("code").join("tides");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    for args in [&["init", "--quiet"][..], &["symbolic-ref", "HEAD", "refs/heads/main"][..]] {
        let out = std::process::Command::new("git").arg("-C").arg(&repo).args(args).output().unwrap();
        assert!(out.status.success());
    }
    std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\n").unwrap();
    assert!(std::process::Command::new("git").arg("-C").arg(&repo).args(["add", "--all"]).status().unwrap().success());
    assert!(
        std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "commit", "--quiet", "-m", "first"])
            .status()
            .unwrap()
            .success()
    );
    assert!(device.add_project(repo.to_str().unwrap()));
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // Turn 1 edits `notes.txt` and delivers a file before crashing; Turn 2 retries and finishes
    // without touching files, preserving both in Turn 2's summary for Verified Completion.
    device.send("deliver and note before crash", std::slice::from_ref(&project.id), None, None);
    let session = started(&updates);
    let done = session_when(&updates, &session, |known| known.state == SessionState::Done && known.turns == 2);
    assert_eq!(done.recovery, None);
    let changes = done.changes.expect("Turn 1's repository edits carry into the retried turn");
    assert_eq!((changes.turn, changes.files), (2, 1));
    let handed = done.handed.expect("Turn 1's delivered file carries into the retried turn");
    assert_eq!((handed.changed_turn, handed.files), (Some(2), 1));
}

#[test]
fn an_agent_that_turns_the_work_down_says_so_and_the_session_waits_for_it() {
    let (home, _host, device, updates, _storefront) = bench("signed-out");
    assert!(device.add_project(folder(&home, "signed-out", true).to_str().unwrap()));
    let projects = projects_when(&updates, |projects| projects.len() == 2);
    let project = projects.into_iter().find(|project| project.name == "signed-out").unwrap();
    device.send("Anything", std::slice::from_ref(&project.id), None, None);
    let session = started(&updates);
    let says = ended(&updates, &session, SessionState::Stopped).says;
    assert!(says.contains("turned this down (\u{201c}Authentication required\u{201d})"), "{says}");
    assert!(says.contains("it may be signed out, or its plan may have ended"), "{says}");
}

#[test]
fn sessions_with_no_project_share_one_folder() {
    let (home, _host, device, updates, _storefront) = bench("general");
    for asked in ["Nowhere in particular", "Nowhere either"] {
        device.send(asked, &[], None, None);
        let session = started(&updates);
        let full = message(&updates);
        assert!(full.contains("in `general` with 0 more"), "{full}");
        assert!(ended(&updates, &session, SessionState::Done).projects.is_empty());
    }
    assert!(home.join("general").is_dir());
}

#[test]
fn a_session_looked_at_and_left_is_settled_until_it_goes_on() {
    let (_home, _host, device, updates, storefront) = bench("settle");
    device.send("slow", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    assert!(device.settle(&session));
    device.stop(&session);
    assert!(!ended(&updates, &session, SessionState::Stopped).settled);
    device.settle(&session);
    let settled = sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && known.settled));
    assert_eq!(settled[0].state, SessionState::Stopped);
    let (_late, late_updates) = common::device(&_home);
    assert!(sessions_when(&late_updates, |sessions| !sessions.is_empty())[0].settled);
    device.send("Go on", &[], Some(&session), None);
    let again = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.state == SessionState::Running)
    });
    assert!(!again[0].settled);
}

fn in_background(known: &SessionSummary) -> usize {
    known.tasks.iter().filter(|task| matches!(task.state, TaskState::Running | TaskState::Paused)).count()
}

#[test]
fn a_build_left_running_in_the_background_keeps_its_session_busy_and_the_agent_goes_on_by_itself() {
    let (home, _host, device, updates, storefront) = bench("background");
    device.send("Build it in the background", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let of = |sessions: Vec<SessionSummary>| sessions.into_iter().find(|known| known.id == session).unwrap();
    let left = of(sessions_when(&updates, |sessions| {
        sessions
            .iter()
            .any(|known| known.id == session && known.state == SessionState::Done && in_background(known) == 1)
    }));
    assert_eq!((left.tasks[0].name.as_str(), left.tasks[0].kind.as_str()), ("Build the app", "shell"));
    assert!(left.says.starts_with("Started."), "{}", left.says);
    assert!(device.does(Call::TaskOutput { session: session.clone(), task: "bg-1".into() }));
    let printed = until(&updates, |update| match update {
        Update::Printed(printed) => Some(printed.clone()),
        _ => None,
    });
    assert!(printed.text.contains("Linking") && printed.task == "bg-1", "{printed:?}");
    let woke = of(sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.state == SessionState::Running && known.turns == 1)
    }));
    assert_eq!(woke.says, "The build finished");
    let done = of(sessions_when(&updates, |sessions| {
        sessions
            .iter()
            .any(|known| known.id == session && known.state == SessionState::Done && known.says.starts_with("Built."))
    }));
    assert_eq!((done.turns, in_background(&done), done.tasks[0].state), (1, 0, TaskState::Completed));
    let (reader, heard) = common::device(&home);
    connected(&heard);
    reader.watch(&session);
    let answers = steps_when(&heard, |steps| steps.iter().filter(|step| step.by == By::Answer).count() == 2);
    let kinds: Vec<By> = answers.iter().map(|step| step.by).collect();
    let last_answer = kinds.iter().rposition(|by| *by == By::Answer).unwrap();
    assert!(answers[..last_answer].iter().any(|step| step.text == "Read build.log"), "{answers:?}");
}

#[test]
fn grok_builds_subagents_show_what_they_do_and_answer_and_end_when_it_says_so() {
    let home = home("grok-subagents");
    let _host = host_with(&home, [scripted_agent(), vec!["--grok".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    device.send("Count the lines", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let of = |sessions: Vec<SessionSummary>| sessions.into_iter().find(|known| known.id == session).unwrap();
    let left = of(sessions_when(&updates, |sessions| {
        sessions
            .iter()
            .any(|known| known.id == session && known.state == SessionState::Done && in_background(known) == 1)
    }));
    let named: Vec<(&str, &str)> = left.tasks.iter().map(|task| (task.name.as_str(), task.kind.as_str())).collect();
    assert_eq!(named, [("Count lines in a.txt", "subagent"), ("Count lines in b.txt", "subagent")]);
    let over = of(sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && !known.tasks.is_empty() && in_background(known) == 0)
    }));
    assert!(over.tasks.iter().all(|task| task.state == TaskState::Completed), "{:?}", over.tasks);

    let (reader, heard) = common::device(&home);
    connected(&heard);
    assert!(reader.watch(&session));
    let is_card = |step: &&Step| step.detail.as_ref().is_some_and(|detail| detail.subagent.is_some());
    let steps = steps_of(&heard, &session, |steps| steps.iter().filter(is_card).count() == 2);
    let cards: Vec<_> = steps
        .iter()
        .filter(is_card)
        .map(|step| {
            let detail = step.detail.as_ref().unwrap();
            let did: Vec<&str> =
                detail.subagent.as_ref().unwrap().steps.iter().map(|step| step.text.as_str()).collect();
            (step.text.as_str(), detail.status, detail.output.as_deref().unwrap_or_default(), did)
        })
        .collect();
    assert_eq!(
        cards,
        [
            ("Subagent \u{b7} Count lines in b.txt", StepStatus::Done, "LINES: 3", vec!["Read b.txt"]),
            ("Subagent \u{b7} Count lines in a.txt", StepStatus::Done, "LINES: 2", vec!["Read a.txt"]),
        ]
    );
}

#[test]
fn acp_v2_subagents_are_cards_with_what_they_do_and_one_left_at_work_is_called_off() {
    let (home, _host, device, updates, storefront) = bench_v2("v2-subagents");
    device.send("Delegate the counting", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let of = |sessions: Vec<SessionSummary>| sessions.into_iter().find(|known| known.id == session).unwrap();
    let left = of(sessions_when(&updates, |sessions| {
        sessions
            .iter()
            .any(|known| known.id == session && known.state == SessionState::Done && in_background(known) == 1)
    }));
    let task = left.tasks.iter().find(|task| task.state == TaskState::Running).unwrap();
    assert_eq!((task.name.as_str(), task.says.as_str(), task.can_stop), ("Count the ebbs", "Read tides.csv", true));
    let usage = left.context_usage.as_ref().unwrap();
    assert_eq!((usage.used, usage.tokens), (24_000, Some(30_000)), "its subagents' tokens count with its own");
    assert!(device.does(Call::StopTask { session: session.clone(), task: task.id.clone() }));
    let over = of(sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && !known.tasks.is_empty() && in_background(known) == 0)
    }));
    let mut ends: Vec<_> = over.tasks.iter().map(|task| (task.name.as_str(), task.state)).collect();
    ends.sort_by_key(|(name, _)| *name);
    assert_eq!(ends, [("Count the ebbs", TaskState::Stopped), ("Count the tides", TaskState::Completed)]);

    let (reader, heard) = common::device(&home);
    connected(&heard);
    assert!(reader.watch(&session));
    let is_card = |step: &&Step| step.detail.as_ref().is_some_and(|detail| detail.subagent.is_some());
    let steps = steps_of(&heard, &session, |steps| {
        let done = |step: &&Step| step.detail.as_ref().is_some_and(|detail| detail.status == StepStatus::Done);
        steps.iter().filter(is_card).filter(done).count() == 2
    });
    let cards: Vec<_> = steps
        .iter()
        .filter(is_card)
        .map(|step| {
            let detail = step.detail.as_ref().unwrap();
            let subagent = detail.subagent.as_ref().unwrap();
            let did: Vec<&str> = subagent.steps.iter().map(|step| step.text.as_str()).collect();
            (step.text.as_str(), detail.status, subagent.brief.as_deref(), detail.output.as_deref(), did)
        })
        .collect();
    let task = Some("Count its lines.");
    assert_eq!(
        cards,
        [
            (
                "Subagent \u{b7} Count the ebbs",
                StepStatus::Done,
                task,
                Some("Type: Explore\n\nCount its lines."),
                vec!["Read tides.csv"]
            ),
            ("Subagent \u{b7} Count the tides", StepStatus::Done, task, Some("Three tides."), vec!["Read tides.csv"]),
        ]
    );
}

#[test]
fn what_an_acp_v2_subagent_asks_from_its_own_session_reaches_the_person_and_the_answer_goes_back() {
    let (_home, _host, device, updates, storefront) = bench_v2("v2-subagent-asks");
    device.send("Delegate with care", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let request = ended(&updates, &session, SessionState::Waiting).request.unwrap();
    assert_eq!((request.title.as_str(), request.what.as_deref()), ("Clear the silt", Some("rm -r silt")));
    assert!(device.choose(&session, &request.id, "yes"));
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "It was told yes.");
}

#[test]
fn opencodes_subagents_are_cards_that_go_on_after_the_turn_and_say_nothing_in_its_answer() {
    let home = home("opencode-subagents");
    let _host = host_with(&home, [scripted_agent(), vec!["--opencode".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    device.send("Count the lines", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let is_card = |step: &&Step| step.detail.as_ref().is_some_and(|detail| detail.subagent.is_some());
    let steps = steps_of(&updates, &session, |steps| {
        steps.iter().filter(is_card).any(|step| step.detail.as_ref().unwrap().status == StepStatus::Done)
    });
    let cards: Vec<_> = steps.iter().filter(is_card).collect();
    let [card] = &cards[..] else { panic!("the call that starts it is no card of its own: {cards:?}") };
    let detail = card.detail.as_ref().unwrap();
    let subagent = detail.subagent.as_ref().unwrap();
    assert_eq!(card.text, "Subagent \u{b7} Count the tides");
    assert_eq!((subagent.kind.as_deref(), subagent.brief.as_deref()), (Some("explore"), Some("Count its lines.")));
    assert_eq!(subagent.steps.iter().map(|step| step.text.as_str()).collect::<Vec<_>>(), ["Read tides.csv"]);
    assert_eq!(detail.output.as_deref(), Some("Three tides."));
    let answers: Vec<&str> = steps.iter().filter(|step| step.by == By::Answer).map(|step| step.text.as_str()).collect();
    assert_eq!(answers, ["It is being counted."]);
}

/// The cards of the two subagents an agent delegates to, one of which ends only after the turn: each
/// with what it was asked, `did` and answered, and not a word of theirs in the answer to the person.
#[track_caller]
fn both_subagents_are_cards(updates: &Receiver<Update>, session: &SessionId, did: &str) {
    let is_card = |step: &&Step| step.detail.as_ref().is_some_and(|detail| detail.subagent.is_some());
    let steps = steps_of(updates, session, |steps| {
        let done = |step: &&Step| step.detail.as_ref().is_some_and(|detail| detail.status == StepStatus::Done);
        steps.iter().filter(is_card).filter(done).count() == 2
    });
    let cards: Vec<_> = steps
        .iter()
        .filter(is_card)
        .map(|step| {
            let detail = step.detail.as_ref().unwrap();
            let subagent = detail.subagent.as_ref().unwrap();
            assert_eq!(
                (subagent.kind.as_deref(), subagent.brief.as_deref()),
                (Some("Explore"), Some("Count its lines."))
            );
            assert_eq!(subagent.steps.iter().map(|step| step.text.as_str()).collect::<Vec<_>>(), [did]);
            (step.text.as_str(), detail.output.as_deref())
        })
        .collect();
    assert_eq!(
        cards,
        [
            ("Subagent \u{b7} Count the tides", Some("Three tides.")),
            ("Subagent \u{b7} Count the ebbs", Some("Four ebbs.")),
        ]
    );
    let others: Vec<_> = steps.iter().filter(|step| step.detail.is_some() && !is_card(step)).collect();
    assert!(others.is_empty(), "a call that starts one is no card of its own: {others:?}");
    let answers: Vec<&str> = steps.iter().filter(|step| step.by == By::Answer).map(|step| step.text.as_str()).collect();
    assert_eq!(answers, ["One is still being counted."]);
    let over = sessions_when(updates, |sessions| {
        sessions.iter().any(|known| known.id == *session && !known.tasks.is_empty() && in_background(known) == 0)
    });
    let tasks = &over.iter().find(|known| known.id == *session).unwrap().tasks;
    assert!(tasks.len() == 2 && tasks.iter().all(|task| task.state == TaskState::Completed), "{tasks:?}");
}

#[test]
fn qwen_codes_subagents_are_cards_and_say_nothing_in_its_answer() {
    let home = home("qwen-subagents");
    let _host = host_with(&home, [scripted_agent(), vec!["--qwen".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    device.send("Count the lines", std::slice::from_ref(&storefront.id), None, None);
    both_subagents_are_cards(&updates, &started(&updates), "ReadFile: tides.csv");
}

#[test]
fn kimi_codes_subagents_are_cards_with_what_its_logs_say_they_do() {
    let home = home("kimi-subagents");
    let command = [scripted_agent(), vec!["--kimi".to_owned()]].concat();
    let profile = serde_json::json!({ "command": command, "env": { "KIMI_CODE_HOME": home.join("kimi") } });
    std::fs::create_dir_all(&home).unwrap();
    let profiles = serde_json::json!({ "profiles": { "kimi-here": profile } });
    std::fs::write(home.join("profiles.json"), profiles.to_string()).unwrap();
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    assert!(device.ask(Call::Send(icebow_proto::Saying {
        text: "Count the lines".into(),
        agent: Some("kimi-here".into()),
        projects: vec![storefront.id.clone()],
        ..icebow_proto::Saying::default()
    })));
    both_subagents_are_cards(&updates, &started(&updates), "Read tides.csv");
}

#[test]
fn a_background_task_is_stopped_on_its_own_or_with_its_session() {
    let (_home, _host, device, updates, storefront) = bench("background-stop");
    device.send("Build it in the background and keep it", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && in_background(known) == 1));
    assert!(device.does(Call::StopTask { session: session.clone(), task: "bg-1".into() }));
    let stopped = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| {
            known.id == session && known.tasks.first().is_some_and(|task| task.state == TaskState::Stopped)
        })
    });
    assert_eq!(stopped.iter().find(|known| known.id == session).map(in_background).unwrap(), 0);
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| {
            known.id == session
                && known.state == SessionState::Done
                && known.says.contains("The user stopped background task \"Build the app\" (bg-1)")
        })
    });
}

#[test]
fn what_a_watch_left_running_notices_is_the_agents_alone() {
    let (_home, _host, device, updates, storefront) = bench("watch");
    device.send("Keep a watch on the deploy", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let watching = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && in_background(known) == 1)
    });
    let task = &watching.iter().find(|known| known.id == session).unwrap().tasks[0];
    assert_eq!((task.kind.as_str(), task.can_stop), ("monitor", false));
    assert!(device.does(Call::TaskOutput { session: session.clone(), task: "watch-1".into() }));
    let printed = until(&updates, |update| match update {
        Update::Printed(printed) => Some(printed.clone()),
        _ => None,
    });
    assert!(printed.unseen && printed.text.is_empty() && printed.task == "watch-1", "{printed:?}");
}

#[test]
fn a_quoted_picture_goes_to_the_agent_as_the_picture_it_is() {
    let (_home, _host, device, updates, storefront) = bench("quotes-picture");
    device.send("Please show me the picture", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    answer_of(&updates, &session, "Shown");
    ended(&updates, &session, SessionState::Done);
    std::fs::remove_file(Path::new(&storefront.path).join("shot.png")).unwrap();
    let quote = Quote { reply: "Why is it red?".into(), ..Quote::picture("The shot", "icebow:shown/shot.png") };
    let said = icebow_proto::Saying {
        session: Some(session.clone()),
        about: vec![quote.clone()],
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(said)), "a reply to a quoted picture is enough to send");
    let steps = steps_when(&updates, |steps| steps.iter().any(|step| step.about == [quote.clone()]));
    assert!(steps.iter().any(|step| step.by == By::Person && step.files.is_empty()), "it is quoted, not sent again");
    let full = answer_of(&updates, &session, "Why is it red?");
    assert!(full.contains("Shown a picture: image/png"), "the kept copy reaches the agent: {full}");
    assert!(full.contains("> ![The shot](icebow:shown/shot.png)\n\nWhy is it red?"), "{full}");
}

#[test]
fn a_question_about_selected_words_carries_them_to_the_agent() {
    let (_home, _host, device, updates, storefront) = bench("about");
    device.send("First", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    device.send("How was that measured?", &[], Some(&session), Some("turn 1 of a new session"));
    let steps = steps_when(&updates, |steps| steps.iter().any(|step| step.by == By::Person));
    let said = steps.last().unwrap();
    assert_eq!(
        (said.text.as_str(), said.about.as_slice()),
        ("How was that measured?", [Quote::from("turn 1 of a new session")].as_slice())
    );
    let full = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 2") => Some(text.clone()),
        _ => None,
    });
    assert!(
        full.ends_with(
            "You said: About this, from what you showed me:\n\n> turn 1 of a new session\n\nHow was that measured?"
        ),
        "{full}"
    );
    let both = vec![Quote::from("turn 1"), Quote::from("a new session")];
    let said = icebow_proto::Saying {
        text: "And these?".into(),
        session: Some(session.clone()),
        about: both.clone(),
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(said)));
    let steps = steps_when(&updates, |steps| steps.iter().any(|step| step.text == "And these?"));
    assert_eq!(steps.iter().find(|step| step.text == "And these?").unwrap().about, both);
    let full = answer_of(&updates, &session, "And these?");
    let asked = "You said: About these, from what you showed me:\n\n> turn 1\n\n> a new session\n\nAnd these?";
    assert!(full.ends_with(asked), "{full}");
    let replied = Quote { words: "turn 2".into(), reply: "Why a second turn?".into() };
    let said = icebow_proto::Saying {
        session: Some(session.clone()),
        about: vec![replied.clone()],
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(said)), "a reply to a quote is enough to send");
    steps_when(&updates, |steps| steps.iter().any(|step| step.by == By::Person && step.about == [replied.clone()]));
    let full = answer_of(&updates, &session, "Why a second turn?");
    let asked = "You said: About this, from what you showed me:\n\n> turn 2\n\nWhy a second turn?";
    assert!(full.ends_with(asked), "{full}");
}

#[test]
fn an_agent_that_predicts_nothing_is_asked_nothing_of_icebows_own() {
    let (_home, _host, device, updates, storefront) = bench("fallback");
    device.send("Be quiet about what comes next", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let steps = steps_when(&updates, |steps| steps.len() == 3);
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.next, None);
    while let Ok(update) = updates.recv_timeout(std::time::Duration::from_millis(400)) {
        match update {
            Update::Steps { steps: later, .. } => assert_eq!(later, steps),
            Update::Message { text, .. } => panic!("it was asked something more: {text}"),
            Update::Sessions(sessions) => assert_eq!(sessions[0].state, SessionState::Done),
            _ => {}
        }
    }
    device.send("And then?", &[], Some(&session), None);
    let full = until(&updates, |update| match update {
        Update::Message { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert!(full.contains("turn 2 of a new session"), "{full}");
}

#[test]
fn a_running_session_keeps_the_host_awake_until_it_stops() {
    let (_home, _host, device, updates, storefront) = bench("awake-while-busy");
    let awake = |wanted: bool| {
        assert!(device.does(Call::Settings {}));
        until(&updates, |update| match update {
            Update::Settings(settings) if settings.awake_now == wanted => Some(()),
            _ => None,
        })
    };
    awake(false);
    if !common::stays_awake() {
        return;
    }
    device.send("slow", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Running);
    awake(true);
    assert!(device.does(Call::Stop { session }));
    awake(false);
}

#[test]
fn bare_files_without_text_start_and_continue_a_session() {
    let (home, _host, device, updates, storefront) = bench("bare-files");
    let first_file = home.join("crash.ips");
    std::fs::write(&first_file, "panic in main thread").unwrap();
    let start = icebow_proto::Saying {
        projects: vec![storefront.id.clone()],
        files: vec![first_file.to_string_lossy().into_owned()],
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(start)), "a bare file is enough to start a session");
    let session = started(&updates);
    let full = answer_of(&updates, &session, "With crash.ips: panic in main thread");
    assert!(full.contains("With crash.ips: panic in main thread"), "{full}");
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.title, "crash.ips");
    assert_eq!(done.asked.as_deref(), Some(""));

    let second_file = home.join("notes.txt");
    std::fs::write(&second_file, "second file contents").unwrap();
    let follow = icebow_proto::Saying {
        session: Some(session.clone()),
        files: vec![second_file.to_string_lossy().into_owned()],
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(follow)), "a bare file is enough to continue a session");
    let steps = steps_when(&updates, |steps| {
        steps.iter().any(|step| step.by == By::Person && step.files.iter().any(|f| f.name == "notes.txt"))
    });
    let said = steps.iter().find(|step| step.by == By::Person).unwrap();
    assert_eq!(said.text, "");
    let full = answer_of(&updates, &session, "With notes.txt: second file contents");
    assert!(full.contains("With notes.txt: second file contents"), "{full}");
}

#[test]
fn slash_compact_runs_native_compaction_and_clears_prior_rewind_points() {
    let (_home, _host, device, updates, storefront) = bench("slash-compact");
    device.send("A lengthy one", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let done = sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == session && s.turns == 1 && s.state == SessionState::Done)
    })
    .into_iter()
    .find(|s| s.id == session)
    .unwrap();
    assert_eq!(done.context_usage.as_ref().map(|u| u.used), Some(31_000));

    // Send a second user turn so a rewind/fork point is attached to it.
    device.send("Second turn", std::slice::from_ref(&storefront.id), Some(&session), None);
    let with_point = steps_when(&updates, |steps| {
        steps
            .iter()
            .any(|s| s.by == By::Person && s.text == "Second turn" && s.point.as_ref().is_some_and(|p| p.rewind))
    });
    assert!(with_point.iter().any(|s| s.by == By::Person && s.text == "Second turn"));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == session && s.turns == 2 && s.state == SessionState::Done)
    });

    // Typing `/compact keep auth diff` intercepts cleanly through `sessions.compact` (native slash).
    device.send("/compact keep auth diff", std::slice::from_ref(&storefront.id), Some(&session), None);
    let steps = steps_when(&updates, |steps| {
        steps.iter().any(|s| {
            s.by == By::Compacted
                && s.compacted.as_ref().is_some_and(|c| {
                    c.status == icebow_proto::CompactionStatus::Completed
                        && c.trigger == icebow_proto::CompactionTrigger::Manual
                        && c.summary.contains("keep auth diff")
                        && c.after_tokens == Some(24_000)
                })
        })
    });
    // No fake user bubble should be recorded for `/compact`.
    assert!(
        !steps.iter().any(|s| s.by == By::Person && s.text.starts_with("/compact")),
        "slash /compact must not create a By::Person bubble: {steps:?}"
    );
    // Prior rewind/fork points must be cleared after compaction completes.
    let second = steps.iter().find(|s| s.by == By::Person && s.text == "Second turn").unwrap();
    assert!(!second.point.as_ref().is_some_and(|p| p.rewind || p.fork), "prior point should be cleared: {second:?}");
    let done = sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == session && s.turns == 3 && s.state == SessionState::Done)
    })
    .into_iter()
    .find(|s| s.id == session)
    .unwrap();
    assert_eq!(done.context_usage.as_ref().map(|u| u.used), Some(24_000));
}

#[test]
fn fresh_handoff_compaction_resets_agent_session_and_seeds_next_turn_from_summary() {
    let (_home, _host, device, updates, storefront) = bench("handoff-compact");
    device.send("First request about tides", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == session && s.turns == 1 && s.state == SessionState::Done)
    });

    // Explicitly request host-driven fresh handoff compaction with focus instructions.
    assert!(device.compact(
        session.clone(),
        Some("keep tide parser bug".into()),
        icebow_proto::CompactMode::FreshHandoff,
    ));
    let steps = steps_when(&updates, |steps| {
        steps.iter().any(|s| {
            s.by == By::Compacted
                && s.compacted.as_ref().is_some_and(|c| {
                    c.status == icebow_proto::CompactionStatus::Completed
                        && c.trigger == icebow_proto::CompactionTrigger::HostHandoff
                        && c.summary.contains("keep tide parser bug")
                })
        })
    });
    assert!(steps.iter().any(|s| s.by == By::Compacted));
    let done = sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == session && s.turns == 2 && s.state == SessionState::Done)
    })
    .into_iter()
    .find(|s| s.id == session)
    .unwrap();
    assert_eq!(done.context_usage, None, "fresh handoff clears stale context_usage until new session reports");

    // Next turn opens a fresh ACP session seeded with the compaction summary via `handover::told`.
    device.send("echo prompt", std::slice::from_ref(&storefront.id), Some(&session), None);
    let echoed = answer_of(&updates, &session, "Summary of earlier work (from session compaction):");
    assert!(echoed.contains("Handoff summary preserving: keep tide parser bug"), "{echoed}");
    assert!(!echoed.contains("First request about tides"), "pre-compaction message should not be repeated: {echoed}");
}

/// A session whose agent is to begin afresh in it, with what came before to be told.
fn handed_off(device: &Client, updates: &Receiver<Update>, project: &Project) -> SessionId {
    device.send("First request about tides", std::slice::from_ref(&project.id), None, None);
    let session = started(updates);
    done_after(updates, &session, 1);
    assert!(device.compact(session.clone(), None, icebow_proto::CompactMode::FreshHandoff));
    done_after(updates, &session, 2);
    session
}

fn done_after(updates: &Receiver<Update>, session: &SessionId, turns: u64) {
    sessions_when(updates, |sessions| {
        sessions.iter().any(|s| s.id == *session && s.turns == turns && s.state == SessionState::Done)
    });
}

#[test]
fn words_said_while_a_command_runs_carry_what_came_before() {
    let (_home, _host, device, updates, storefront) = bench("command-steered-recap");
    let session = handed_off(&device, &updates, &storefront);
    device.send("/review slowly", &[], Some(&session), None);
    steps_of(&updates, &session, |steps| steps.iter().any(|step| step.text.contains("sleep 600")));
    device.send("echo prompt: and the moon", &[], Some(&session), None);
    let told = answer_of(&updates, &session, "echo prompt: and the moon");
    assert!(told.contains("Summary of earlier work (from session compaction):"), "{told}");
    done_after(&updates, &session, 3);
    device.send("echo prompt: go on", &[], Some(&session), None);
    assert_eq!(answer_of(&updates, &session, "echo prompt: go on"), "echo prompt: go on", "it is told once");
}

#[test]
fn an_agent_yet_to_be_told_what_came_before_is_told_it_to_compact_it() {
    let (_home, _host, device, updates, storefront) = bench("compact-untold");
    let session = handed_off(&device, &updates, &storefront);
    // Left to its own `/compact`, it would sum up a session with nothing in it.
    device.send("/compact keep the tide tables", &[], Some(&session), None);
    let steps = steps_of(&updates, &session, |steps| {
        steps.iter().filter_map(|step| step.compacted.as_ref()).any(|compacted| {
            compacted.status == icebow_proto::CompactionStatus::Completed
                && compacted.summary.contains("keep the tide tables")
        })
    });
    let last = steps.iter().rev().find_map(|step| step.compacted.as_ref()).unwrap();
    assert_eq!(last.trigger, icebow_proto::CompactionTrigger::HostHandoff, "{last:?}");
    done_after(&updates, &session, 3);
    device.send("echo prompt: go on", &[], Some(&session), None);
    let told = answer_of(&updates, &session, "echo prompt: go on");
    assert!(told.contains("Handoff summary preserving: keep the tide tables"), "{told}");
}

#[test]
fn a_command_first_leaves_what_came_before_for_the_next_words_even_after_a_restart() {
    let (home, host, device, updates, storefront) = bench("command-before-recap");
    let session = handed_off(&device, &updates, &storefront);

    // The agent begins afresh with a command, which it runs only when nothing comes before it.
    device.send("/review echo prompt", &[], Some(&session), None);
    assert_eq!(answer_of(&updates, &session, "/review echo prompt"), "/review echo prompt");
    done_after(&updates, &session, 3);

    // Its session is taken up again as it is, and it still has to hear what came before.
    drop(host);
    let _host = host_with_agent(&home);
    connected(&updates);
    device.send("echo prompt: go on", &[], Some(&session), None);
    let told = answer_of(&updates, &session, "echo prompt: go on");
    assert!(told.contains("Summary of earlier work (from session compaction):"), "{told}");
    done_after(&updates, &session, 4);
    device.send("echo prompt: and on", &[], Some(&session), None);
    let told = answer_of(&updates, &session, "echo prompt: and on");
    assert_eq!(told, "echo prompt: and on", "it is told once");
}

#[test]
fn acp_v2_session_completes_via_state_update_and_renders_plan_update_todos() {
    let home = home("acp-v2-end-to-end");
    let mut cmd = scripted_agent();
    cmd.push("--v2".into());
    let _host = host_with(&home, cmd);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    device.send("run v2 plan", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let steps = steps_of(&updates, &session, |steps| {
        steps.iter().any(|s| s.by == By::Answer && s.text.contains("Handled: run v2 plan"))
    });
    let todos_step = steps.iter().find(|s| !s.todos.is_empty()).expect("expected v2 plan_update todos");
    assert_eq!(todos_step.todos.len(), 3);
    assert_eq!(todos_step.todos[0].state, icebow_proto::TodoState::Done);
    assert_eq!(todos_step.todos[1].state, icebow_proto::TodoState::Going);
    assert_eq!(todos_step.todos[2].state, icebow_proto::TodoState::Skipped);
}

#[test]
fn acp_v2_opens_with_stdio_mcp_server_applies_config_options_and_resumes_across_restart() {
    let home = home("acp-v2-mcp-resume");
    let mut cmd = scripted_agent();
    cmd.push("--v2".into());
    let start_host = |home: &Path, cmd: Vec<String>| {
        icebowd::start(icebowd::Config {
            home: home.to_path_buf(),
            pace: std::time::Duration::ZERO,
            agent: Some(cmd),
            agents: Vec::new(),
            editors: Vec::new(),
            tool: Some(icebowd::Program::At(env!("CARGO_BIN_EXE_icebowd").into())),
            link: false,
            relays: Some(icebow_link::Relays::Off),
        })
        .unwrap()
    };
    let first = start_host(&home, cmd.clone());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // Opening with an Icebow MCP server exercises strict ACP v2 `mcpServers[0].type == "stdio"`,
    // inline `configOptions` with `configId`, and inline `availableCommands`.
    device.send("First v2 turn", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let mut saw_done = false;
    let mut saw_v2_options = false;
    let mut saw_v2_commands = false;
    until(&updates, |update| {
        match update {
            Update::Settings(settings) => {
                if settings.options.iter().any(|opt| opt.id == "model" && opt.current == "default") {
                    saw_v2_options = true;
                }
                if settings.commands.iter().any(|c| c.name == "review") {
                    saw_v2_commands = true;
                }
            }
            Update::Sessions(sessions) => {
                if let Some(known) = sessions.iter().find(|known| known.id == session) {
                    if known.state == SessionState::Stopped {
                        panic!("v2 session stopped unexpectedly: {}", known.says);
                    }
                    if known.state == SessionState::Done {
                        saw_done = true;
                    }
                }
            }
            _ => {}
        }
        (saw_done && saw_v2_options && saw_v2_commands).then_some(())
    });

    // Switching model exercises strict ACP v2 `session/set_config_option` (`type: "id"`).
    assert!(device.does(Call::Prefer { session: session.clone(), option: "model".into(), value: "large".into() }));
    sessions_when(&updates, |sessions| {
        sessions
            .iter()
            .any(|known| known.id == session && known.chosen.iter().any(|c| c.id == "model" && c.value == "large"))
    });

    // Restarting icebowd must re-attach via ACP v2 `session/resume` (with `mcpServers[0].type == "stdio"`)
    // rather than failing with `-32602 Invalid params` or starting over.
    drop(first);
    let _second = start_host(&home, cmd);
    connected(&updates);
    device.send("Follow-up after restart", &[], Some(&session), None);
    let reply = answer_of(&updates, &session, "Follow-up after restart");
    assert!(
        reply.contains("Resumed (remembered: First v2 turn). Set to: model large, mode ask."),
        "expected resumed ACP v2 session with chosen model preserved: {reply}"
    );
    ended(&updates, &session, SessionState::Done);
}

#[test]
fn strict_acp_v1_agent_rejecting_v2_falls_back_cleanly_to_v1() {
    let home = home("acp-strict-v1-fallback");
    let mut cmd = scripted_agent();
    cmd.push("--strict-v1".into());
    let _host = host_with(&home, cmd);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    device.send("Check fallback", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
}

#[test]
fn acp_v2_without_meta_steering_steers_mid_turn_via_session_prompt() {
    let home = home("acp-v2-steer");
    let mut cmd = scripted_agent();
    cmd.push("--v2".into());
    let _host = host_with(&home, cmd);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    device.send("Work steadily", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    until(&updates, |update| match update {
        Update::Saying { session: of, text } if *of == session && text.contains("Waiting") => Some(()),
        _ => None,
    });
    assert!(device.send("Adjust the plan now", &[], Some(&session), None));
    let heard = answer_of(&updates, &session, "Heard while working");
    assert!(heard.contains("Heard while working: Adjust the plan now"), "{heard}");
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.held.is_empty(), "ACP v2 follow-up must steer immediately, not queue: {:?}", done.held);
    assert_eq!(done.turns, 1);
}

#[test]
fn antigravity_steers_messages_sent_while_session_is_still_opening() {
    let home = home("antigravity-slow-open-steer");
    let _host =
        host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned(), "--slow-open".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    device.send("Look around", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    // Send a follow-up immediately while `agy` is still in `initialize` (`live.steers == false`).
    assert!(device.send("And check these images", &[], Some(&session), None));
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.held.is_empty(), "startup-held follow-up must steer into Turn 1 once agy opens: {:?}", done.held);
    assert_eq!(done.turns, 1, "follow-up must be steered into Turn 1 rather than waiting for Turn 2");

    let (reader, heard) = common::device(&home);
    connected(&heard);
    assert!(reader.watch(&session));
    let steps = steps_of(&heard, &session, |steps| steps.iter().any(|step| step.by == By::Answer));
    assert!(
        steps.iter().any(|step| step.by == By::Person && step.text.contains("And check these images")),
        "steered follow-up must appear in Turn 1 timeline: {steps:?}"
    );
}

#[test]
fn mid_turn_context_repo_add_and_remove_updates_immediately_and_auto_reconnects_after_turn() {
    let home = home("mid-turn-context-repo");
    let _host = host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);

    let storefront_path = folder(&home, "storefront", true);
    let blutter_path = folder(&home, "blutter", true);
    assert!(device.add_project(storefront_path.to_str().unwrap()));
    assert!(device.add_project(blutter_path.to_str().unwrap()));
    let projects = projects_when(&updates, |projects| projects.len() == 2);
    let storefront = projects.iter().find(|p| p.name == "storefront").unwrap().clone();
    let blutter = projects.iter().find(|p| p.name == "blutter").unwrap().clone();

    // Start a session in `storefront` with a mid-turn running prompt.
    device.send("Work steadily", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    until(&updates, |update| match update {
        Update::Saying { session: of, text } if *of == session && text.contains("Waiting") => Some(()),
        _ => None,
    });

    // Add `blutter` mid-turn: summary updates immediately while turn 1 keeps running.
    assert!(device.does(Call::SessionProject { session: session.clone(), project: blutter.id.clone(), include: true }));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| {
            known.id == session
                && known.state == SessionState::Running
                && known.projects == vec!["storefront", "blutter"]
        })
    });

    // Finish turn 1 via steering — turn 1 completes cleanly without being interrupted by the folder add.
    assert!(device.send("wrap up", &[], Some(&session), None));
    let heard = answer_of(&updates, &session, "Heard while working");
    assert!(heard.contains("Heard while working: wrap up"), "{heard}");
    ended(&updates, &session, SessionState::Done);

    // After turn 1 finishes, ACP auto-reconnects via `session/load` or `session/resume` with
    // `blutter` in `additionalDirectories`, so turn 2 sees `with 1 more` on a resumed session.
    assert!(device.send("Check workspace", &[], Some(&session), None));
    let turn2 = answer_of(&updates, &session, "Check workspace");
    assert!(
        turn2.contains("a session picked up again, in `storefront` with 1 more."),
        "expected auto-reconnected session with 1 additional repo: {turn2}"
    );
    ended(&updates, &session, SessionState::Done);

    // Remove the initial `storefront` repo while idle: summary updates and ACP reconnects in `blutter`.
    assert!(device.does(Call::SessionProject {
        session: session.clone(),
        project: storefront.id.clone(),
        include: false,
    }));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.projects == vec!["blutter"])
    });

    assert!(device.send("Check switched", &[], Some(&session), None));
    let turn3 = answer_of(&updates, &session, "Check switched");
    assert!(
        turn3.contains("a session picked up again, in `blutter` with 0 more.")
            && turn3.contains("removed repository: storefront"),
        "expected reconnected session in `blutter` with 0 additional repos and removal notice: {turn3}"
    );
    ended(&updates, &session, SessionState::Done);

    // Remove the last remaining repo while idle: falls back to `general` cleanly.
    assert!(device.does(Call::SessionProject {
        session: session.clone(),
        project: blutter.id.clone(),
        include: false,
    }));
    sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && known.projects.is_empty()));

    assert!(device.send("Check empty", &[], Some(&session), None));
    let turn4 = answer_of(&updates, &session, "Check empty");
    assert!(
        turn4.contains("a session picked up again, in `general` with 0 more.")
            && turn4.contains("removed repository: blutter"),
        "expected reconnected session in `general` with removal notice: {turn4}"
    );
    ended(&updates, &session, SessionState::Done);
}
