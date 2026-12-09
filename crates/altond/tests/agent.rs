mod common;

use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};

use alton_client::{By, Client, Step, Update};
use alton_proto::{Call, ChoiceKind, Project, Quote, Request, SessionId, SessionState, SessionSummary, TaskState};
use common::{Person, connected, device, home, host, host_with, host_with_agent, scripted_agent, sessions_when, until};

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
        Update::Refused(why) => Some(why.clone()),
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

fn bench(name: &str) -> (PathBuf, altond::Running, Client, Receiver<Update>, Project) {
    let home = home(name);
    let host = host_with_agent(&home);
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

    let instead = alton_proto::Saying { text: "What do you remember now?".into(), ..alton_proto::Saying::default() };
    assert!(device.ask(Call::Rewind { session: session.clone(), to: said, then: Some(instead) }));
    let full = answer_of(&updates, &session, "You said: What do you remember now?");
    assert!(full.contains("Remembered: First\n"), "Second was taken out: {full}");
    let now = steps_of(&updates, &session, |steps| steps.iter().any(|step| step.text == "What do you remember now?"));
    assert!(now.iter().all(|step| step.text != "Second"), "{now:?}");
}

/// What is heard of what was said: taken, or not sent and why.
fn fate(updates: &Receiver<Update>) -> (alton_client::Said, Option<String>) {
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
    let saying = |text: &str| alton_proto::Saying { text: text.into(), ..alton_proto::Saying::default() };
    let first = alton_proto::Saying { projects: vec![storefront.id.clone()], ..saying("First") };
    let said = device.say(Call::Send(first)).unwrap();
    assert_eq!(fate(&updates), (said, None));
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);

    let gone = home.join("desk").join("gone.txt").to_string_lossy().into_owned();
    let attached = alton_proto::Saying { session: Some(session.clone()), files: vec![gone], ..saying("Read this") };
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
    let instead = Call::Rewind { session: session.clone(), to, then: Some(saying("Instead")) };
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
    let rewind = Call::Rewind { session: session.clone(), to, then: None };
    std::thread::scope(|scope| {
        let first = scope.spawn(|| alton_client::ask_once(&home, rewind.clone()));
        let received = gate.with_file_name("rewind-received");
        common::eventually(|| received.is_file().then_some(()));
        let second = alton_client::ask_once(&home, rewind.clone()).unwrap_err();
        assert!(second.contains("already going back"), "{second}");
        let followup =
            alton_proto::Saying { session: Some(session.clone()), text: "Another turn".into(), ..Default::default() };
        let refused = alton_client::ask_once(&home, Call::Send(followup)).unwrap_err();
        assert!(refused.contains("going back"), "{refused}");
        std::fs::remove_file(&gate).unwrap();
        first.join().unwrap().unwrap();
    });
    device.send("What do you remember now?", &[], Some(&session), None);
    let answer = answer_of(&updates, &session, "Remembered:");
    assert!(answer.contains("Remembered: First\n"), "{answer}");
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
    ended(&updates, &session, SessionState::Done);
    let expected = std::fs::read(std::path::Path::new(&storefront.path).join("viewed.png")).unwrap();
    let mut source = session;
    for _ in 0..2 {
        assert!(device.ask(Call::Fork { session: source, before: None }));
        source = started(&updates);
        let steps = steps_of(&updates, &source, pictured);
        let file = &steps.iter().find(|s| s.by == By::Picture).unwrap().files[0];
        let reply = alton_client::ask_once(&home, Call::Attached { session: source.clone() }).unwrap();
        let path =
            alton_client::save(reply["from"].as_str().unwrap(), &alton_client::asked_by(file), &home.join("downloads"))
                .unwrap();
        assert_eq!(std::fs::read(path).unwrap(), expected);
    }
}

#[test]
fn a_picture_the_answer_shows_from_a_file_is_kept_so_that_any_device_loads_it_and_a_fork_still_does() {
    let (home, _host, device, updates, storefront) = bench("shows");
    device.send("Please show me the picture", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let answer = answer_of(&updates, &session, "Shown");
    assert!(answer.contains("![The shot](alton:shown/shot.png)"), "{answer}");
    ended(&updates, &session, SessionState::Done);
    let file = Path::new(&storefront.path).join("shot.png");
    let expected = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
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
        alton_proto::change_pictures(answer, |address| {
            shown = alton_proto::HandedFile::from_words(address);
            None
        });
        let shown = shown.unwrap_or_else(|| panic!("the answer shows a kept picture: {answer}"));
        assert_eq!(shown.at, if fork { "shown-w1" } else { "shown" }, "{answer}");
        let reply = alton_client::ask_once(&home, Call::Attached { session: source.clone() }).unwrap();
        let from = reply["from"].as_str().unwrap();
        let path = alton_client::save(from, &alton_client::asked_by(&shown), &home.join("downloads")).unwrap();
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
    let whose: Vec<alton_client::By> = steps.iter().map(|step| step.by).collect();
    let (words, todos, did) = (alton_client::By::AgentSaid, alton_client::By::Todos, alton_client::By::Agent);
    assert_eq!(whose, [words, todos, did, did, did]);
    let going = alton_proto::Todo { text: "Look at the folder".into(), state: alton_proto::TodoState::Going };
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
    assert_eq!(offered(&updates, &session), "Commit the changes");
    device.send("What do you remember?", &[], Some(&session), None);
    let next = answer_of(&updates, &session, "Remembered:");
    assert!(
        !next.contains("most likely to send you next"),
        "Antigravity is not asked to guess the next request in its own conversation: {next}"
    );
    assert!(
        next.contains("turn 2 of a new session"),
        "guessing on a side session did not advance the main turn count: {next}"
    );
    let done = ended(&updates, &session, SessionState::Done);
    assert_ne!(done.title, "Aside Title", "updates from the side prediction session must not rename the main session");
    assert_eq!(offered(&updates, &session), "Run the tests again");
}

#[test]
fn antigravity_predicts_aside_while_planning_without_leaving_plan_mode() {
    let home = home("antigravity-plan-predict");
    let _host = host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    device.send("Look around", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    assert_eq!(offered(&updates, &session), "Run the tests again");
    assert!(device.does(Call::Prefer { session: session.clone(), option: "mode".into(), value: "plan".into() }));
    sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && !known.chosen.is_empty()));
    device.send("Check the notes", &[], Some(&session), None);
    let done = ended(&updates, &session, SessionState::Done);
    assert!(
        done.chosen.iter().any(|choice| choice.id == "mode" && choice.value == "plan"),
        "expected mode=plan, got {:?}",
        done.chosen
    );
    assert_eq!(offered(&updates, &session), "Run the tests again");
    device.send("What mode are we in?", &[], Some(&session), None);
    let reply = answer_of(&updates, &session, "mode plan");
    assert!(reply.contains("mode plan"), "the side session's mode update must not touch plan mode: {reply}");
    assert!(reply.contains("turn 3 of a new session"), "main session turn count stayed clean: {reply}");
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
                        c.status == alton_proto::CompactionStatus::Completed && c.after_tokens == Some(31_000)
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
fn what_altons_own_tool_is_busy_with_reaches_devices_watching_now_or_later_and_ends_with_the_turn() {
    let (home, _host, device, updates, storefront) = bench("busy");
    device.send("A slow one", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    steps_when(&updates, |steps| steps.iter().any(|step| step.text == "Run sleep 600"));
    let working = "Working in another session\u{2026}".to_owned();
    let tell = Call::Busy { session: session.clone(), text: Some(working.clone()), call: None };
    alton_client::ask_once(&home, tell).unwrap();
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

fn asked(updates: &Receiver<Update>, session: &SessionId) -> Request {
    ended(updates, session, SessionState::Waiting).request.expect("a waiting session says what it waits for")
}

#[test]
fn what_the_agent_asks_reaches_every_device_and_the_first_answer_is_the_answer() {
    let (home, _host, device, updates, storefront) = bench("allow");
    let (other, other_updates) = common::device(&home);
    device.send("Please allow it", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let request = asked(&updates, &session);
    assert_eq!(request.what.as_deref(), Some("npm install lru-cache"));
    let offered: Vec<_> = request.choices.iter().map(|choice| (choice.name.as_str(), choice.kind)).collect();
    let always = "Yes, and allow npm install commands in this folder";
    assert_eq!(
        offered,
        [("Yes", ChoiceKind::AllowOnce), (always, ChoiceKind::AllowAlways), ("No", ChoiceKind::RejectOnce)]
    );
    assert_eq!(asked(&other_updates, &session), request);
    assert!(other.choose(&session, &request.id, "yes"));
    let steps = steps_when(&updates, |steps| !steps.is_empty());
    assert_eq!(steps[0].text, "You chose \u{201c}Yes\u{201d}");
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!((done.says.as_str(), done.request), ("I was told yes.", None));
    device.choose(&session, &request.id, "no");
    assert_eq!(refused(&updates), "That has already been answered.");
}

#[test]
fn saying_no_is_an_answer_the_agent_hears() {
    let (_home, _host, device, updates, storefront) = bench("deny");
    device.send("Please allow it", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let request = asked(&updates, &session);
    device.choose(&session, &request.id, "maybe");
    assert_eq!(refused(&updates), "That is not one of the choices.");
    device.choose(&session, &request.id, "no");
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "I was told no.");
}

#[test]
fn an_agent_that_asks_only_this_once_gets_altons_always_and_alike_commands_run_unasked_from_then_on() {
    let (home, first, device, updates, storefront) = bench("always");
    let run = "Run these as Antigravity asks:\ngh api repos/a --jq '.name' | head -n 5\ngh api repos/b | head -n 9\n\
               gh pr merge 3";
    device.send(run, std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let request = asked(&updates, &session);
    let offered: Vec<_> = request.choices.iter().map(|choice| (choice.name.as_str(), choice.kind)).collect();
    let always = "Allow, and let it run gh api and head commands without asking, for the rest of this session";
    assert_eq!(
        offered,
        [("Allow", ChoiceKind::AllowOnce), (always, ChoiceKind::AllowAlways), ("Deny", ChoiceKind::RejectOnce)]
    );
    assert!(device.choose(&session, &request.id, &request.choices[1].id));
    let merge = until(&updates, |update| match update {
        Update::Sessions(all) => all
            .iter()
            .find(|known| known.id == session)
            .and_then(|known| known.request.clone())
            .filter(|asked| asked.what.as_deref() == Some("gh pr merge 3")),
        _ => None,
    });
    assert_eq!(merge.choices.len(), 3, "another subcommand is asked about, with its own always");
    assert!(device.choose(&session, &merge.id, "deny"));
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "I was told allow, then allow, then deny.");
    drop(first);
    let _second = host_with_agent(&home);
    connected(&updates);
    device.send("Run these as Antigravity asks:\ngh api repos/c | head -n 1", &[], Some(&session), None);
    assert_eq!(answer_of(&updates, &session, "I was told allow."), "I was told allow.", "it outlasts the host");
}

#[test]
fn antigravity_runs_routine_commit_push_and_pr_create_without_asking_but_still_asks_before_merge_or_force_push() {
    let (_home, _host, device, updates, storefront) = bench("routine-git-pr");
    let run = "Run these as Antigravity asks:\n\
               git add -A && git commit -m \"Ship feature\"\n\
               git push -u origin HEAD\n\
               gh pr create --title \"Ship feature\" --body \"Summary\"\n\
               gh pr merge 12\n\
               git push --force origin HEAD";
    device.send(run, std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let merge = asked(&updates, &session);
    assert_eq!(merge.what.as_deref(), Some("gh pr merge 12"), "commit/push/pr create ran unasked");
    assert!(device.choose(&session, &merge.id, "deny"));
    let force = until(&updates, |update| match update {
        Update::Sessions(all) => all
            .iter()
            .find(|known| known.id == session)
            .and_then(|known| known.request.clone())
            .filter(|asked| asked.what.as_deref() == Some("git push --force origin HEAD")),
        _ => None,
    });
    assert!(device.choose(&session, &force.id, "deny"));
    assert_eq!(
        ended(&updates, &session, SessionState::Done).says,
        "I was told allow, then allow, then allow, then deny, then deny."
    );
}

#[test]
fn antigravity_lazy_mcp_claims_auto_allow_without_cards_while_other_servers_still_prompt() {
    let (_home, _host, device, updates, storefront) = bench("lazy-mcp-claim");
    let run = "Call lazy MCP as Antigravity asks:\n\
               alton:claim:split\n\
               alton:release_claim:inline\n\
               github:claim:split";
    device.send(run, std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let other = asked(&updates, &session);
    assert_eq!(other.what.as_deref(), Some("MCP Tool claim"), "only the non-Alton MCP server prompts");
    assert!(device.choose(&session, &other.id, "deny"));
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "I was told allow, then allow, then deny.");
}

/// A session set to plan mode, whose agent then asks to carry out its plan in its second turn.
fn propose(device: &Client, updates: &Receiver<Update>, project: &Project) -> (SessionId, Request) {
    device.send("Look around", std::slice::from_ref(&project.id), None, None);
    let session = started(updates);
    ended(updates, &session, SessionState::Done);
    assert!(device.does(Call::Prefer { session: session.clone(), option: "mode".into(), value: "plan".into() }));
    sessions_when(updates, |sessions| sessions.iter().any(|known| known.id == session && !known.chosen.is_empty()));
    device.send("Please propose how to fix the tides", &[], Some(&session), None);
    let request = asked(updates, &session);
    (session, request)
}

#[test]
fn a_plan_comes_whole_with_auto_mode_offered_first_and_the_session_keeps_the_mode_it_was_approved_with() {
    let (_home, _host, device, updates, storefront) = bench("plan-approved");
    let (session, plan) = propose(&device, &updates, &storefront);
    assert_eq!(plan.title, "It has a plan for you to approve.");
    assert_eq!(plan.what.as_deref(), Some("Fix the Tuesday times"));
    assert!(plan.plan.as_deref().is_some_and(|plan| plan.contains("1. Read the tide tables")), "{plan:?}");
    let ids: Vec<&str> = plan.choices.iter().map(|choice| choice.id.as_str()).collect();
    assert_eq!(ids, ["exit-plan-auto", "exit-plan-default", "exit-plan-bypass", "reject"]);
    assert_eq!(plan.choices[0].name, "Yes, and use auto mode", "auto mode is offered first");
    assert!(device.choose(&session, &plan.id, "exit-plan-auto"));
    let chose = |step: &Step| step.by == By::Moment && step.text.starts_with("You chose");
    let steps = steps_of(&updates, &session, |steps| steps.iter().any(chose));
    let at = steps.iter().position(chose).unwrap();
    assert_eq!(steps[at - 1].by, By::Proposal, "the plan stays in the conversation, before the answer to it");
    assert_eq!(Some(steps[at - 1].text.as_str()), plan.plan.as_deref());
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.says, "Building. In mode auto from here on.");
    let mode: Vec<(&str, &str)> =
        done.chosen.iter().map(|chosen| (chosen.id.as_str(), chosen.value.as_str())).collect();
    assert_eq!(mode, [("mode", "auto")], "the session's mode follows the agent out of plan mode");
    device.send("Look again", &[], Some(&session), None);
    let again = answer_of(&updates, &session, "turn 3");
    assert!(again.ends_with("Set to: model default, mode auto."), "the next turn stays out of plan mode: {again}");
}

#[test]
fn keeping_the_agent_planning_ends_its_turn_and_the_session_rests_in_plan_mode() {
    let (_home, _host, device, updates, storefront) = bench("plan-kept");
    let (session, plan) = propose(&device, &updates, &storefront);
    assert!(device.choose(&session, &plan.id, "reject"));
    let mut moment_steps: Option<Vec<Step>> = None;
    let mut rested: Option<SessionSummary> = None;
    until(&updates, |update| {
        match update {
            Update::Steps { session: of, steps } if *of == session && steps.iter().any(|s| s.by == By::Moment) => {
                moment_steps = Some(steps.clone());
            }
            Update::Sessions(sessions) => {
                if let Some(found) = sessions.iter().find(|s| s.id == session && s.state == SessionState::Done) {
                    rested = Some(found.clone());
                }
            }
            _ => {}
        }
        (moment_steps.is_some() && rested.is_some()).then_some(())
    });
    let steps = moment_steps.unwrap();
    assert!(steps.iter().any(|step| step.text == "You chose \u{201c}No, keep planning\u{201d}"), "{steps:?}");
    let rests = rested.unwrap();
    assert_eq!(rests.request, None);
    assert_eq!(rests.chosen.iter().map(|chosen| chosen.value.as_str()).collect::<Vec<_>>(), ["plan"]);
    device.send("Look again", &[], Some(&session), None);
    assert!(answer_of(&updates, &session, "turn 3").ends_with("Set to: model default, mode plan."));
}

#[test]
fn what_the_person_says_while_a_plan_waits_sends_the_agent_back_to_planning_and_goes_to_it_next() {
    let (_home, _host, device, updates, storefront) = bench("plan-revised");
    let (session, plan) = propose(&device, &updates, &storefront);
    let about = Quote { words: "Fix the Tuesday times".into(), reply: "Monday too".into() };
    let said = alton_proto::Saying {
        text: "Keep the old Wednesday times".into(),
        session: Some(session.clone()),
        about: vec![about],
        ..Default::default()
    };
    assert!(device.does(Call::Send(said)));
    let revised = answer_of(&updates, &session, "turn 3");
    assert!(revised.contains("> Fix the Tuesday times\n\nMonday too"), "{revised}");
    assert!(revised.contains("Keep the old Wednesday times"), "{revised}");
    let answered = |step: &Step| step.by == By::Answer && step.text.contains("Wednesday");
    let steps = steps_of(&updates, &session, |steps| steps.iter().any(answered));
    let chose: Vec<&str> = steps.iter().filter(|step| step.by == By::Moment).map(|step| step.text.as_str()).collect();
    assert_eq!(chose, ["You chose \u{201c}No, keep planning\u{201d}"]);
    let rests = ended(&updates, &session, SessionState::Done);
    assert!(rests.held.is_empty() && rests.request.is_none(), "{rests:?}");
    device.choose(&session, &plan.id, "exit-plan-auto");
    assert_eq!(refused(&updates), "That has already been answered.");
}

/// A session set to plan mode whose agent, as Antigravity does, writes its plan for the person to
/// review and asks for their approval only in words, ending its turn on it.
fn planned_in_words(device: &Client, updates: &Receiver<Update>, project: &Project) -> (SessionId, Request) {
    device.send("Look around", std::slice::from_ref(&project.id), None, None);
    let session = started(updates);
    ended(updates, &session, SessionState::Done);
    assert!(device.does(Call::Prefer { session: session.clone(), option: "mode".into(), value: "plan".into() }));
    sessions_when(updates, |sessions| sessions.iter().any(|known| known.id == session && !known.chosen.is_empty()));
    device.send("Please plan it in words", &[], Some(&session), None);
    let request = asked(updates, &session);
    (session, request)
}

#[test]
fn allowing_all_while_it_plans_answers_what_it_asks_until_it_is_done_planning_queued_or_still_to_come() {
    let (_home, _host, device, updates, storefront) = bench("plan-allow");
    device.send("Look around", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    assert!(device.does(Call::Prefer { session: session.clone(), option: "mode".into(), value: "plan".into() }));
    sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && !known.chosen.is_empty()));
    device.send("Please look around while planning", &[], Some(&session), None);
    let request = asked(&updates, &session);
    assert_eq!(request.what.as_deref(), Some("ls -la"));
    let offered: Vec<(&str, ChoiceKind)> =
        request.choices.iter().map(|choice| (choice.name.as_str(), choice.kind)).collect();
    assert_eq!(
        offered,
        [
            ("Allow", ChoiceKind::AllowOnce),
            ("Allow all while it plans", ChoiceKind::AllowAlways),
            ("Deny", ChoiceKind::RejectOnce)
        ]
    );
    assert!(device.choose(&session, &request.id, &request.choices[1].id));
    let said = answer_of(&updates, &session, "Allowed:");
    assert!(said.ends_with("Allowed: allow, allow, allow."), "the one asked behind it and the one asked later: {said}");
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.request.is_none(), "{done:?}");
}

#[test]
fn a_plan_an_agent_asks_about_only_in_words_is_put_as_a_card_whose_yes_sets_its_mode_and_tells_it_to_go_on() {
    let (_home, _host, device, updates, storefront) = bench("plan-in-words");
    let (session, plan) = planned_in_words(&device, &updates, &storefront);
    assert_eq!(
        (plan.title.as_str(), plan.what.as_deref()),
        ("It has a plan for you to approve.", Some("Chart Staithes"))
    );
    assert!(plan.plan.as_deref().is_some_and(|plan| plan.ends_with("Written in turn 2.")), "{plan:?}");
    let offered: Vec<(&str, &str)> =
        plan.choices.iter().map(|choice| (choice.id.as_str(), choice.name.as_str())).collect();
    assert_eq!(
        offered,
        [
            ("auto", "Yes, and use auto mode"),
            ("ask", "Yes, in ask first mode"),
            ("bypass", "Yes, in bypass mode"),
            ("keep-planning", "No, keep planning")
        ]
    );
    assert!(device.choose(&session, &plan.id, "auto"));
    let went = answer_of(&updates, &session, "turn 3");
    assert!(went.contains("You said: Approved. Go ahead with the plan."), "{went}");
    assert!(went.ends_with("Set to: model default, mode auto."), "the agent left plan mode first: {went}");
    let steps = steps_of(&updates, &session, |steps| steps.iter().any(|step| step.by == By::Proposal));
    let kept = steps.iter().position(|step| step.by == By::Proposal).unwrap();
    assert_eq!(steps[kept + 1].text, "You chose \u{201c}Yes, and use auto mode\u{201d}");
    assert!(steps.iter().all(|step| !step.text.contains("implementation_plan.md")), "the plan is no step: {steps:?}");
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.chosen.iter().map(|chosen| chosen.value.as_str()).collect::<Vec<_>>(), ["auto"]);
}

#[test]
fn no_to_a_plan_asked_about_in_words_leaves_the_agent_planning_and_words_said_instead_go_to_it() {
    let (_home, _host, device, updates, storefront) = bench("plan-in-words-no");
    let (session, plan) = planned_in_words(&device, &updates, &storefront);
    assert!(device.choose(&session, &plan.id, "keep-planning"));
    let rests = ended(&updates, &session, SessionState::Done);
    assert_eq!(rests.chosen.iter().map(|chosen| chosen.value.as_str()).collect::<Vec<_>>(), ["plan"]);
    device.send("Please plan it in words", &[], Some(&session), None);
    let again = asked(&updates, &session);
    assert!(
        again.plan.as_deref().is_some_and(|plan| plan.ends_with("Written in turn 3.")),
        "no turn went on: {again:?}"
    );
    device.send("Chart Whitby instead", &[], Some(&session), None);
    let revised = answer_of(&updates, &session, "turn 4");
    assert!(revised.contains("You said: Chart Whitby instead"), "{revised}");
    assert!(revised.ends_with("Set to: model default, mode plan."), "{revised}");
}

#[test]
fn the_agents_questions_are_asked_whole_and_the_answers_go_back_in_its_own_form() {
    let (_home, _host, device, updates, storefront) = bench("questions");
    device.send("Please ask me where the tides go", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let asked = asked(&updates, &session);
    assert_eq!(asked.title, "Please answer the following questions.");
    let shown: Vec<(&str, &str, bool, bool)> = asked
        .questions
        .iter()
        .map(|question| (question.header.as_str(), question.text.as_str(), question.many, question.own))
        .collect();
    assert_eq!(
        shown,
        [
            ("Database", "Which database should hold the tide tables?", false, true),
            ("Ports", "Which ports should it chart?", true, true)
        ]
    );
    let choose = Call::Choose {
        session: session.clone(),
        request: asked.id.clone(),
        choice: "nothing".into(),
        override_agent: None,
        override_chosen: Vec::new(),
    };
    assert!(device.does(choose));
    assert_eq!(refused(&updates), "That is not one of the choices.");
    let answers = vec![
        alton_proto::QuestionAnswer {
            question: "question_0".into(),
            picked: vec!["SQLite".into()],
            written: "for now".into(),
        },
        alton_proto::QuestionAnswer {
            question: "question_1".into(),
            picked: vec!["Whitby".into(), "Staithes".into()],
            written: String::new(),
        },
    ];
    assert!(device.does(Call::Reply { session: session.clone(), request: asked.id.clone(), answers }));
    let heard = answer_of(&updates, &session, "Answered.");
    assert!(
        heard.contains(r#""question_0":"SQLite""#) && heard.contains(r#""question_0_custom":"for now""#),
        "{heard}"
    );
    assert!(heard.contains(r#""question_1":["Whitby","Staithes"]"#), "{heard}");
    let steps = steps_of(&updates, &session, |steps| steps.iter().any(|step| step.by == By::Moment));
    let said = steps.iter().find(|step| step.by == By::Moment).map(|step| step.text.as_str());
    assert_eq!(said, Some("You answered \u{201c}SQLite, for now\u{201d} and \u{201c}Whitby, Staithes\u{201d}"));
}

#[test]
fn questions_skipped_tell_the_agent_so_and_a_request_to_allow_takes_no_answers() {
    let (_home, _host, device, updates, storefront) = bench("questions-skipped");
    device.send("Please ask me where the tides go", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let asked = asked(&updates, &session);
    assert!(device.choose(&session, &asked.id, "skip"));
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "Skipped. I will choose for myself.");
    device.send("Please allow it", &[], Some(&session), None);
    let allow = self::asked(&updates, &session);
    assert!(allow.questions.is_empty());
    assert!(device.does(Call::Reply { session: session.clone(), request: allow.id.clone(), answers: Vec::new() }));
    assert_eq!(refused(&updates), "That asks for a choice, not answers.");
}

#[test]
fn ignoring_a_card_and_sending_an_instruction_dismisses_the_card_and_continues() {
    let home = home("ignore-card");
    let _host = host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // Sending an instruction can decline once even when the first choice would persist.
    device.send(
        "Please allow it with permanent denial offered first",
        std::slice::from_ref(&storefront.id),
        None,
        None,
    );
    let session = started(&updates);
    let allow = asked(&updates, &session);
    assert!(allow.questions.is_empty());
    assert!(device.send("Keep the fmt. Continue", &[], Some(&session), None));
    assert_eq!(answer_of(&updates, &session, "I was told"), "I was told no.");
    let reply = answer_of(&updates, &session, "Keep the fmt. Continue");
    assert!(reply.contains("Keep the fmt. Continue"), "{reply}");
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.held.is_empty() && done.request.is_none(), "{done:?}");

    // 2. Question form card ignored -> skipped and user's instruction runs next.
    device.send("Please ask me where the tides go", &[], Some(&session), None);
    let question = asked(&updates, &session);
    assert!(!question.questions.is_empty());
    assert!(device.send("Use Whitby", &[], Some(&session), None));
    let reply = answer_of(&updates, &session, "Use Whitby");
    assert!(reply.contains("Use Whitby"), "{reply}");
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.held.is_empty() && done.request.is_none(), "{done:?}");
}

#[test]
fn what_the_agent_asks_at_once_is_asked_in_turn_and_each_answer_goes_to_what_it_answers() {
    let (_home, _host, device, updates, storefront) = bench("both");
    device.send("Please allow both", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let first = asked(&updates, &session);
    assert_eq!(first.what.as_deref(), Some("npm install lru-cache"));
    assert!(device.choose(&session, &first.id, "no"));
    let next = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.request.as_ref().is_some_and(|it| it.id != first.id))
    });
    let next = next.into_iter().find(|known| known.id == session).unwrap();
    assert_eq!(next.state, SessionState::Waiting);
    let second = next.request.unwrap();
    assert_eq!(second.what.as_deref(), Some("cargo add serde"));
    assert!(device.choose(&session, &second.id, "yes"));
    let chose = |steps: &[Step]| -> Vec<String> {
        steps.iter().filter(|step| step.text.starts_with("You chose")).map(|step| step.text.clone()).collect()
    };
    let steps = steps_when(&updates, |steps| chose(steps).len() == 2);
    assert_eq!(chose(&steps), ["You chose \u{201c}No\u{201d}", "You chose \u{201c}Yes\u{201d}"]);
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "I was told no, then yes.");
}

#[test]
fn what_the_agent_asks_after_its_turn_has_ended_is_asked_and_the_session_then_rests_as_it_was() {
    let (_home, _host, device, updates, storefront) = bench("later");
    device.send("Please ask later", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "I will ask in a moment.");
    let request = asked(&updates, &session);
    assert_eq!(request.what.as_deref(), Some("rm -rf build"));
    assert!(device.choose(&session, &request.id, "yes"));
    let rested = ended(&updates, &session, SessionState::Done);
    assert_eq!((rested.says.as_str(), rested.request), ("I will ask in a moment.", None));
    device.send("Go on", &[], Some(&session), None);
    let full = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("You said: Go on") => Some(text.clone()),
        _ => None,
    });
    assert!(full.contains("After my last turn I was told yes."), "{full}");
}

#[test]
fn a_request_goes_with_a_stop_and_with_the_host() {
    let (home, first, device, updates, storefront) = bench("gone");
    device.send("Please allow it", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let request = asked(&updates, &session);
    device.stop(&session);
    assert_eq!(ended(&updates, &session, SessionState::Stopped).request, None);
    device.choose(&session, &request.id, "yes");
    assert_eq!(refused(&updates), "That has already been answered.");
    device.send("Please allow it again", &[], Some(&session), None);
    asked(&updates, &session);
    drop(first);
    let _second = host_with_agent(&home);
    connected(&updates);
    let after = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.state == SessionState::Stopped)
    });
    assert!(after[0].says.starts_with("Interrupted"), "{}", after[0].says);
    assert_eq!(after[0].request, None);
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
    let _host = altond::start(altond::Config {
        home,
        pace: std::time::Duration::ZERO,
        agent: missing,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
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
    let quote = Quote { reply: "Why is it red?".into(), ..Quote::picture("The shot", "alton:shown/shot.png") };
    let said = alton_proto::Saying {
        session: Some(session.clone()),
        about: vec![quote.clone()],
        ..alton_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(said)), "a reply to a quoted picture is enough to send");
    let steps = steps_when(&updates, |steps| steps.iter().any(|step| step.about == [quote.clone()]));
    assert!(steps.iter().any(|step| step.by == By::Person && step.files.is_empty()), "it is quoted, not sent again");
    let full = answer_of(&updates, &session, "Why is it red?");
    assert!(full.contains("Shown a picture: image/png"), "the kept copy reaches the agent: {full}");
    assert!(full.contains("> ![The shot](alton:shown/shot.png)\n\nWhy is it red?"), "{full}");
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
    let said = alton_proto::Saying {
        text: "And these?".into(),
        session: Some(session.clone()),
        about: both.clone(),
        ..alton_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(said)));
    let steps = steps_when(&updates, |steps| steps.iter().any(|step| step.text == "And these?"));
    assert_eq!(steps.iter().find(|step| step.text == "And these?").unwrap().about, both);
    let full = answer_of(&updates, &session, "And these?");
    let asked = "You said: About these, from what you showed me:\n\n> turn 1\n\n> a new session\n\nAnd these?";
    assert!(full.ends_with(asked), "{full}");
    let replied = Quote { words: "turn 2".into(), reply: "Why a second turn?".into() };
    let said = alton_proto::Saying {
        session: Some(session.clone()),
        about: vec![replied.clone()],
        ..alton_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(said)), "a reply to a quote is enough to send");
    steps_when(&updates, |steps| steps.iter().any(|step| step.by == By::Person && step.about == [replied.clone()]));
    let full = answer_of(&updates, &session, "Why a second turn?");
    let asked = "You said: About this, from what you showed me:\n\n> turn 2\n\nWhy a second turn?";
    assert!(full.ends_with(asked), "{full}");
}

#[test]
fn an_agent_that_predicts_nothing_is_asked_what_comes_next_and_none_of_it_shows() {
    let (_home, _host, device, updates, storefront) = bench("fallback");
    device.send("Be quiet about what comes next", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let steps = steps_when(&updates, |steps| steps.len() == 3);
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.next, None);
    assert_eq!(offered(&updates, &session), "Run the tests again");
    while let Ok(update) = updates.recv_timeout(std::time::Duration::from_millis(400)) {
        match update {
            Update::Steps { steps: later, .. } => assert_eq!(later, steps),
            Update::Message { text, .. } => panic!("the hidden answer showed: {text}"),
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

fn git(folder: &std::path::Path, args: &[&str]) -> String {
    let done = std::process::Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
        .args(args)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8_lossy(&done.stdout).trim().to_owned()
}

#[test]
fn a_session_in_a_worktree_leaves_the_folder_alone_and_its_worktree_goes_once_settled() {
    let home = home("worktree");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    std::fs::write(
        repo.join("tides.csv"),
        "day,high
mon,04:12
tue,05:03
",
    )
    .unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    assert_eq!(project.branch.as_deref(), Some("main"));

    let apart = alton_proto::Saying {
        text: "Please note it".into(),
        projects: vec![project.id.clone()],
        branching: Some(alton_proto::Branching::New { from: alton_proto::Base::Current }),
        ..alton_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(apart)));
    let session = started(&updates);
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.projects, ["tide-tables"]);
    assert_eq!(done.worktree_branch, Some(session.0.clone()));
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");
    assert!(tree.join("notes.txt").is_file(), "the agent worked in the worktree");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "", "the folder itself is as it was");
    let branch = session.0.clone();
    git(&tree, &["add", "--all"]);
    git(&tree, &["commit", "--quiet", "-m", "note it"]);
    let remote = home.join("upstream.git");
    git(&home, &["init", "--bare", remote.to_str().unwrap()]);
    git(&tree, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&tree, &["push", "--set-upstream", "origin", &branch]);

    assert!(device.settle(&session));
    common::eventually(|| (!tree.exists()).then_some(()));
    assert_eq!(git(&repo, &["branch", "--list", &branch]), branch, "work not yet in main keeps its branch");
    let patched = common::eventually(|| {
        assert!(device.does(Call::Patch {
            session: session.clone(),
            turn: None,
            all_turns: false,
            project: None,
            file: None,
        }));
        let patched = until(&updates, |update| match update {
            Update::Patched(patched) if patched.session == session => Some(patched.clone()),
            _ => None,
        });
        patched.projects.into_iter().next()
    });
    assert!(patched.text.contains("+++ b/notes.txt"), "the changes are still there to read: {}", patched.text);

    assert!(device.send("What is in here?", &[], Some(&session), None));
    ended(&updates, &session, SessionState::Running);
    ended(&updates, &session, SessionState::Done);
    assert!(tree.join("notes.txt").is_file(), "going on brings the worktree back on its branch");
}

#[test]
fn a_new_session_starts_before_its_worktree_is_made_and_its_agent_works_there_once_it_is() {
    let home = home("worktree-gated");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    // The worktree's setup hook waits for the gate, so the worktree is not made until the test says.
    let gate = home.join("gate").to_string_lossy().replace('\\', "/");
    #[cfg(unix)]
    let wait = format!("i=0; while [ ! -f '{gate}' ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); done");
    #[cfg(windows)]
    let wait = format!(
        "powershell -NoProfile -Command for($i=0; $i -lt 600 -and -not(Test-Path '{gate}'); $i++){{Start-Sleep -Milliseconds 50}}"
    );
    let config = serde_json::json!({ "worktree": { "setup": [wait] } });
    std::fs::write(repo.join("alton.json"), config.to_string()).unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    let apart = alton_proto::Saying {
        text: "Please note it".into(),
        projects: vec![project.id.clone()],
        branching: Some(alton_proto::Branching::New { from: alton_proto::Base::Current }),
        ..alton_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(apart)));
    let session = started(&updates);
    let busy = until(&updates, |update| match update {
        Update::Busy { session: of, text: Some(text) } if *of == session => Some(text.clone()),
        _ => None,
    });
    assert_eq!(busy, "Preparing worktree\u{2026}");
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");
    assert!(!tree.join("notes.txt").exists(), "the agent waits for its worktree");

    std::fs::write(home.join("gate"), "").unwrap();
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.worktree_branch, Some(session.0.clone()));
    assert!(tree.join("notes.txt").is_file(), "the agent worked in the worktree");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "", "the folder itself is as it was");
}

#[test]
fn a_settled_session_whose_branch_is_all_in_the_trunk_goes_on_in_the_folder_itself() {
    let home = home("in-place");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    let apart = alton_proto::Saying {
        text: "Look around".into(),
        projects: vec![project.id.clone()],
        branching: Some(alton_proto::Branching::New { from: alton_proto::Base::Current }),
        ..alton_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(apart)));
    let session = started(&updates);
    let branch = session.0.clone();
    assert_eq!(ended(&updates, &session, SessionState::Done).worktree_branch.as_deref(), Some(branch.as_str()));
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");
    assert!(tree.is_dir());

    assert!(device.settle(&session));
    common::eventually(|| (!tree.exists()).then_some(()));
    common::eventually(|| git(&repo, &["branch", "--list", &branch]).is_empty().then_some(()));
    assert!(device.send("What is in here?", &[], Some(&session), None));
    ended(&updates, &session, SessionState::Running);
    assert_eq!(ended(&updates, &session, SessionState::Done).worktree_branch, None);
    assert!(!tree.exists(), "going on makes no worktree again");
    assert_eq!(git(&repo, &["branch", "--list", &branch]), "", "nor its branch");
}

#[test]
fn a_branch_renamed_in_a_sessions_worktree_is_the_sessions_and_goes_by_its_new_name_once_settled() {
    let home = home("renamed");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    let apart = alton_proto::Saying {
        text: "Look around".into(),
        projects: vec![project.id.clone()],
        branching: Some(alton_proto::Branching::New { from: alton_proto::Base::Current }),
        ..alton_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(apart)));
    let session = started(&updates);
    let made = session.0.clone();
    assert_eq!(ended(&updates, &session, SessionState::Done).worktree_branch.as_deref(), Some(made.as_str()));
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");

    git(&tree, &["branch", "--move", "tide-fix"]);
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.worktree_branch.as_deref() == Some("tide-fix"))
    });

    assert!(device.settle(&session));
    common::eventually(|| (!tree.exists()).then_some(()));
    common::eventually(|| git(&repo, &["branch", "--list", "tide-fix"]).is_empty().then_some(()));
    assert_eq!(git(&repo, &["branch", "--list", &made]), "", "the name it was made with is not made again");
}

#[test]
fn a_session_carries_on_a_branch_there_already_in_a_folder_of_its_own_and_leaves_it_once_settled() {
    let home = home("carried");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    git(&repo, &["branch", "tide-fix"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    let carried = alton_proto::Saying {
        text: "Look around".into(),
        projects: vec![project.id.clone()],
        branching: Some(alton_proto::Branching::Existing { branch: "tide-fix".into() }),
        ..alton_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(carried)));
    let session = started(&updates);
    assert_eq!(ended(&updates, &session, SessionState::Done).worktree_branch.as_deref(), Some("tide-fix"));
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");
    assert_eq!(git(&tree, &["branch", "--show-current"]), "tide-fix");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main", "the folder itself stays on main");

    assert!(device.settle(&session));
    common::eventually(|| (!tree.exists()).then_some(()));
    let kept = git(&repo, &["branch", "--list", "tide-fix"]);
    assert_eq!(kept, "tide-fix", "all of it is in main, and it stays: the person chose it");
}

#[test]
fn a_same_repo_pr_works_when_its_branch_is_checked_out_and_worktree_errors_keep_their_cause() {
    let home = home("pr-checked-out");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    git(&repo, &["switch", "--quiet", "-c", "tide-fix"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "pr commit"]);
    let pr_sha = git(&repo, &["rev-parse", "HEAD"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // Explicitly asking for an already-checked-out branch surfaces git's underlying cause over RPC.
    let conflict = alton_proto::Saying {
        text: "Conflict".into(),
        projects: vec![project.id.clone()],
        branching: Some(alton_proto::Branching::Existing { branch: "tide-fix".into() }),
        ..alton_proto::Saying::default()
    };
    let said = device.say(Call::Send(conflict)).unwrap();
    let (heard, why) = fate(&updates);
    assert_eq!(heard, said);
    let why = why.expect("checked-out branch conflict should be refused");
    assert!(why.contains("could not make a worktree"), "{why}");
    assert!(why.contains("already used by worktree"), "RPC error should preserve git cause: {why}");

    // A same-repo PR on that same already-checked-out branch falls back to a detached worktree.
    let pr_review = alton_proto::Saying {
        text: "Review PR #93".into(),
        projects: vec![project.id.clone()],
        branching: Some(alton_proto::Branching::PullRequest { number: 93, branch: "tide-fix".into(), fork: false }),
        ..alton_proto::Saying::default()
    };
    let pr_said = device.say(Call::Send(pr_review)).unwrap();
    assert_eq!(fate(&updates), (pr_said, None));
    let session = started(&updates);
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.worktree_branch.as_deref(), Some("tide-fix"));
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), pr_sha);
    assert_eq!(git(&tree, &["branch", "--show-current"]), "", "falls back to detached HEAD");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "tide-fix", "main checkout is untouched");
}

#[test]
fn a_branch_switched_in_a_project_is_told_to_every_device() {
    let home = home("switched");
    let _host = host(&home, 5);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let on = |branch: &'static str| {
        move |projects: &[Project]| projects.first().is_some_and(|project| project.branch.as_deref() == Some(branch))
    };
    projects_when(&updates, on("main"));
    git(&repo, &["switch", "--quiet", "-c", "tide-fix"]);
    projects_when(&updates, on("tide-fix"));
}

#[test]
fn what_a_turn_changed_shows_while_it_still_works() {
    let home = home("changes-while-working");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    device.send("Please note it slowly", std::slice::from_ref(&project.id), None, None);
    let session = started(&updates);
    let changed =
        sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && known.changes.is_some()));
    let known = changed.into_iter().find(|known| known.id == session).unwrap();
    assert_eq!(known.state, SessionState::Running, "the changes show before the turn ends");
    let changes = known.changes.unwrap();
    assert_eq!((changes.turn, changes.files), (1, 1));
    device.stop(&session);
    ended(&updates, &session, SessionState::Stopped);
}

#[test]
fn what_a_turn_changed_is_the_sessions_changes_and_the_host_serves_them() {
    let home = home("changes");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\n").unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "-m", "first"]);
    std::fs::write(repo.join("mine.txt"), "the person's own, from before\n").unwrap();
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    assert!(device.does(Call::Send(alton_proto::Saying {
        text: "What is in here?".into(),
        projects: vec![project.id.clone()],
        branching: Some(alton_proto::Branching::Here),
        ..alton_proto::Saying::default()
    })));
    let session = started(&updates);
    assert_eq!(ended(&updates, &session, SessionState::Done).changes, None);
    device.open_changes(&session);
    assert_eq!(refused(&updates), "That session has changed no files.");

    assert!(device.send("Please note it", &[], Some(&session), None));
    let changed =
        sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && known.changes.is_some()));
    let changes = changed.into_iter().find(|known| known.id == session).unwrap().changes.unwrap();
    assert_eq!((changes.turn, changes.files, changes.projects), (2, 2, vec!["tide-tables".to_owned()]));
    ended(&updates, &session, SessionState::Done);
    assert_eq!(git(&repo, &["log", "--oneline"]).lines().count(), 1);
    assert_eq!(git(&repo, &["status", "--porcelain"]), "M tides.csv\n?? mine.txt\n?? notes.txt");
    assert_eq!(git(&repo, &["for-each-ref", "--format=%(refname)", "refs/alton"]).lines().count(), 4);

    assert!(device.does(Call::Patch {
        session: session.clone(),
        turn: None,
        all_turns: false,
        project: None,
        file: None,
    }));
    let patched = until(&updates, |update| match update {
        Update::Patched(patched) if patched.session == session => Some(patched.clone()),
        _ => None,
    });
    assert_eq!((patched.turn, patched.turns.iter().map(|turn| turn.turn).collect::<Vec<_>>()), (2, vec![2]));
    let place = &patched.projects[0];
    assert_eq!((place.name.as_str(), place.cut), ("tide-tables", false));
    assert_eq!(place.files.len(), 2);
    assert!(place.text.contains("diff --git a/tides.csv b/tides.csv"), "{}", place.text);
    assert!(place.text.contains("+++ b/notes.txt"), "{}", place.text);
    assert!(!place.text.contains("mine.txt"), "what was there before the turn is not its change");

    assert!(device.does(Call::Patch {
        session: session.clone(),
        turn: Some(2),
        all_turns: false,
        project: Some(place.at),
        file: Some("tides.csv".into()),
    }));
    let single = until(&updates, |update| match update {
        Update::Patched(patched)
            if patched.session == session && patched.projects[0].file.as_deref() == Some("tides.csv") =>
        {
            Some(patched.clone())
        }
        _ => None,
    });
    assert!(single.projects[0].text.contains("diff --git a/tides.csv b/tides.csv"));
    assert!(!single.projects[0].text.contains("notes.txt"), "single-file diff includes only the selected file");
    assert_eq!(single.projects[0].files.len(), 2, "file list stays complete while viewing a single file");

    device.open_changes(&session);
    let (openers, opener) = until(&updates, |update| match update {
        Update::Opened { session: of, openers, opener } if *of == session => Some((openers.clone(), opener.clone())),
        _ => None,
    });
    let offered: Vec<_> = openers.iter().map(|opener| (opener.id.as_str(), opener.name.as_str())).collect();
    assert_eq!((offered, opener), (vec![("quill", "Quill")], None));

    let opened = || std::fs::read_to_string(home.join("opened.txt")).unwrap_or_default();
    assert!(device.does(alton_proto::Call::OpenIn { session: session.clone(), opener: "quill".into() }));
    let asked = common::eventually(|| Some(opened()).filter(|asked| asked.lines().count() >= 4));
    let lines: Vec<&str> = asked.lines().collect();
    assert_eq!(lines[..2], [repo.to_str().unwrap(), "--goto"]);
    assert_eq!(lines[2], format!("{}:1", repo.join("notes.txt").display()));
    assert_eq!(lines[3], format!("{}:3", repo.join("tides.csv").display()));
    device.open_changes(&session);
    let chosen = until(&updates, |update| match update {
        Update::Opened { opener, .. } => Some(opener.clone()),
        _ => None,
    });
    assert_eq!(chosen.as_deref(), Some("quill"));
    device.does(alton_proto::Call::OpenIn { session: session.clone(), opener: "typewriter".into() });
    assert_eq!(refused(&updates), "This host cannot open things there.");

    assert!(device.send("And note it again", &[], Some(&session), None));
    let later = sessions_when(&updates, |sessions| {
        sessions
            .iter()
            .any(|known| known.id == session && known.changes.as_ref().is_some_and(|changes| changes.turn == 3))
    });
    assert_eq!(later.into_iter().find(|known| known.id == session).unwrap().changes.unwrap().files, 2);
    ended(&updates, &session, SessionState::Done);
    assert!(device.does(Call::Patch {
        session: session.clone(),
        turn: None,
        all_turns: false,
        project: None,
        file: None,
    }));
    let latest = until(&updates, |update| match update {
        Update::Patched(patched) if patched.session == session && patched.turn == 3 => Some(patched.clone()),
        _ => None,
    });
    let said: Vec<_> = latest.turns.iter().map(|turn| turn.said.as_str()).collect();
    assert_eq!(said, ["And note it again", "Please note it"]);

    assert!(device.does(Call::Patch {
        session: session.clone(),
        turn: None,
        all_turns: true,
        project: None,
        file: None,
    }));
    let cumulative = until(&updates, |update| match update {
        Update::Patched(patched) if patched.session == session && patched.all_turns => Some(patched.clone()),
        _ => None,
    });
    assert!(cumulative.all_turns);
    assert_eq!(cumulative.projects[0].files.len(), 2);
}

#[test]
fn archiving_an_unsettled_session_removes_its_worktree_and_a_settled_branch_goes_once_merged_later() {
    let home = home("worktree-later");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let (remote, repo) = (home.join("upstream.git"), home.join("code/tide-tables"));
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
    git(&repo, &["init", "--quiet"]);
    std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\n").unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "-m", "first"]);
    git(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&repo, &["push", "--quiet", "-u", "origin", "main"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // 1. Archiving an unsettled worktree session removes its worktree directory.
    let first = alton_proto::Saying {
        text: "Please note it".into(),
        projects: vec![project.id.clone()],
        branching: Some(alton_proto::Branching::New { from: alton_proto::Base::Current }),
        ..alton_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(first)));
    let s1 = started(&updates);
    ended(&updates, &s1, SessionState::Done);
    let tree1 = home.join("worktrees").join(&s1.0).join("tide-tables");
    git(&tree1, &["add", "--all"]);
    git(&tree1, &["commit", "--quiet", "-m", "note 1"]);
    assert!(device.does(Call::Archive { session: s1.clone(), archived: true }));
    common::eventually(|| (!tree1.exists()).then_some(()));

    // 2. Settling a session before its branch merges removes the worktree now and deletes the
    //    branch later once it lands, fast-forwarding local `main` to `origin/main`.
    let second = alton_proto::Saying {
        text: "Please note it".into(),
        projects: vec![project.id.clone()],
        branching: Some(alton_proto::Branching::New { from: alton_proto::Base::Current }),
        ..alton_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(second)));
    let s2 = started(&updates);
    ended(&updates, &s2, SessionState::Done);
    let tree2 = home.join("worktrees").join(&s2.0).join("tide-tables");
    let branch2 = s2.0.clone();
    git(&tree2, &["add", "--all"]);
    git(&tree2, &["commit", "--quiet", "-m", "note 2"]);
    let head2 = git(&tree2, &["rev-parse", "HEAD"]);

    assert!(device.settle(&s2));
    common::eventually(|| (!tree2.exists()).then_some(()));
    assert_eq!(git(&repo, &["branch", "--list", &branch2]), branch2, "unmerged branch stays at first");

    // Push `branch2`'s commit to `origin/main` (as when merged upstream while local `main` lags).
    git(&repo, &["push", "--quiet", "origin", &format!("{head2}:refs/heads/main")]);
    git(&repo, &["update-ref", "refs/remotes/origin/main", &head2]);
    assert!(device.settle(&s2));
    common::eventually(|| git(&repo, &["branch", "--list", &branch2]).is_empty().then_some(()));
    common::eventually(|| (git(&repo, &["rev-parse", "HEAD"]) == head2).then_some(()));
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
    let start = alton_proto::Saying {
        projects: vec![storefront.id.clone()],
        files: vec![first_file.to_string_lossy().into_owned()],
        ..alton_proto::Saying::default()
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
    let follow = alton_proto::Saying {
        session: Some(session.clone()),
        files: vec![second_file.to_string_lossy().into_owned()],
        ..alton_proto::Saying::default()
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
                    c.status == alton_proto::CompactionStatus::Completed
                        && c.trigger == alton_proto::CompactionTrigger::Manual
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
        alton_proto::CompactMode::FreshHandoff,
    ));
    let steps = steps_when(&updates, |steps| {
        steps.iter().any(|s| {
            s.by == By::Compacted
                && s.compacted.as_ref().is_some_and(|c| {
                    c.status == alton_proto::CompactionStatus::Completed
                        && c.trigger == alton_proto::CompactionTrigger::HostHandoff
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
