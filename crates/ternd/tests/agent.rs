//! A host with an agent and projects, over the real way in (a socket, or loopback on Windows). The agent is a scripted one that
//! speaks ACP as Claude Code's adapter does: what M1's second slice promises, without a model.

mod common;

use std::{path::PathBuf, sync::mpsc::Receiver};

use common::{Person, connected, device, home, host, host_with_agent, json, send, sessions_when, until};
use tern_client::{By, Client, Step, Update};
use tern_proto::{ChoiceKind, Project, Request, SessionId, SessionState, SessionSummary};

/// A folder for a project, inside the test's host folder. With `repository`, it looks like one.
fn folder(home: &std::path::Path, name: &str, repository: bool) -> PathBuf {
    let folder = home.join("code").join(name);
    std::fs::create_dir_all(if repository { folder.join(".git") } else { folder.clone() }).unwrap();
    folder.canonicalize().unwrap()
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

/// What `session`'s agent predicts the person will say next, once it has said.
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

/// A device on a host with the scripted agent and one project, `storefront`.
fn bench(name: &str) -> (PathBuf, ternd::Running, Client, Receiver<Update>, Project) {
    let home = home(name);
    let host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    (home, host, device, updates, project)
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
    // The same folder twice, a file, and a folder that is not there are each said in words.
    device.add_project(web.to_str().unwrap());
    assert_eq!(refused(&updates), "That folder is already a project.");
    std::fs::write(home.join("note.txt"), "x").unwrap();
    device.add_project(home.join("note.txt").to_str().unwrap());
    assert!(refused(&updates).ends_with("is a file. A project is a folder."));
    device.add_project(home.join("gone").to_str().unwrap());
    assert!(refused(&updates).starts_with("There is no folder at"));
    // A second folder of the same name is told apart, and is not a repository.
    std::fs::create_dir_all(home.join("clients/web")).unwrap();
    device.add_project(home.join("clients/web").to_str().unwrap());
    let two = projects_when(&updates, |projects| projects.len() == 2);
    assert_eq!((two[1].name.as_str(), two[1].repository), ("web (clients)", false));
    // A device that connects later hears them with everything else.
    let (_late, late_updates) = common::device(&home);
    assert_eq!(projects_when(&late_updates, |projects| !projects.is_empty()), two);
    // Forgetting one leaves its folder as it was.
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
    // What it said on its way is kept among what it did, where it said it, as its own words.
    let steps = steps_when(&updates, |steps| steps.len() == 4);
    let said: Vec<&str> = steps.iter().map(|step| step.text.as_str()).collect();
    assert_eq!(said, ["I'll look around first.", "Look at the folder", "Read README.md", "Run ls"]);
    let whose: Vec<tern_client::By> = steps.iter().map(|step| step.by).collect();
    let (words, did) = (tern_client::By::AgentSaid, tern_client::By::Agent);
    assert_eq!(whose, [words, did, did, did]);
    // What the agent said last is kept in full, and its opening is the session's sentence.
    let full = message(&updates);
    assert!(full.starts_with("**Looked.** This is turn 1 of a new session, in `storefront` with 1 more."), "{full}");
    assert!(full.ends_with("You said: What is in here?"), "{full}");
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.says, "Looked. This is turn 1 of a new session, in storefront with 1 more.");
    assert_eq!(done.projects, ["storefront", "storefront-web"]);
    // What the agent predicts comes next arrives after the turn, and is kept on the session as an
    // offer for whichever device the person picks up.
    assert_eq!(offered(&updates, &session), "Show me the largest file");
}

#[test]
fn saying_more_continues_the_session_in_the_same_agent_session() {
    let (_home, _host, device, updates, storefront) = bench("more");
    device.send("First", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    assert!(device.send("And then?", &[], Some(&session), None));
    // What the person said is in the timeline, and the session runs again under its first title.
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
    // Going on, it guesses nothing: the last guess was about a turn that is over.
    assert_eq!(ended(&updates, &session, SessionState::Running).next, None);
    // What is said to a session that is going waits for its turn to end.
    device.send("Too soon", &[], Some(&session), None);
    let waiting = until(&updates, |update| match update {
        Update::Sessions(sessions) => {
            sessions.iter().find(|known| known.id == session)?.held.first().map(|held| held.text.clone())
        }
        _ => None,
    });
    assert_eq!(waiting, "Too soon");
}

#[test]
fn what_the_agent_writes_reaches_a_watching_device_as_it_writes_and_then_whole() {
    let (_home, _host, device, updates, storefront) = bench("saying");
    device.send("ponder this", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    // Its words so far, a few times a second, each time all of them: they grow.
    let mut heard: Vec<String> = Vec::new();
    let whole = until(&updates, |update| match update {
        Update::Saying { session: of, text } if *of == session => {
            heard.push(text.clone());
            None
        }
        Update::Message { session: of, text, .. } if *of == session => Some(text.clone()),
        _ => None,
    });
    assert_eq!(whole, "Thinking it over, one word at a time. Done pondering.");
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
    // One step in plain words while it does; what it keeps is not shown. Then the turn goes on.
    let steps = steps_when(&updates, |steps| steps.len() == 5);
    let said: Vec<&str> = steps.iter().map(|step| step.text.as_str()).collect();
    let sums_up = "The agent is summing up the work so far so that it can go on. This can take a minute or two";
    assert_eq!(said, [sums_up, "I'll look around first.", "Look at the folder", "Read README.md", "Run ls"]);
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.says.starts_with("Looked."), "{}", done.says);
}

#[test]
fn stopping_ends_the_turn_and_the_session_can_go_on() {
    let (_home, _host, device, updates, storefront) = bench("halt");
    device.send("A slow one", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    steps_when(&updates, |steps| steps.iter().any(|step| step.text == "Run sleep 600"));
    device.stop(&session);
    assert_eq!(ended(&updates, &session, SessionState::Stopped).says, "Stopped by you.");
    // The agent was told to stop, not thrown away: the next turn is the same session's second.
    device.send("Go on", &[], Some(&session), None);
    let full = until(&updates, |update| match update {
        Update::Message { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert!(full.contains("turn 2 of a new session"), "{full}");
    ended(&updates, &session, SessionState::Done);
}

/// The request `session` waits on, once a device hears that it waits.
fn asked(updates: &Receiver<Update>, session: &SessionId) -> Request {
    ended(updates, session, SessionState::Waiting).request.expect("a waiting session says what it waits for")
}

#[test]
fn what_the_agent_asks_reaches_every_device_and_the_first_answer_is_the_answer() {
    let (home, _host, device, updates, storefront) = bench("allow");
    let (other, other_updates) = common::device(&home);
    device.send("Please allow it", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    // The session waits, and says what for, with the agent's own choices.
    let request = asked(&updates, &session);
    assert_eq!(request.what.as_deref(), Some("npm install lru-cache"));
    let offered: Vec<_> = request.choices.iter().map(|choice| (choice.name.as_str(), choice.kind)).collect();
    let always = "Yes, and allow npm install commands in this folder";
    assert_eq!(
        offered,
        [("Yes", ChoiceKind::AllowOnce), (always, ChoiceKind::AllowAlways), ("No", ChoiceKind::RejectOnce)]
    );
    assert_eq!(asked(&other_updates, &session), request);
    // The other device answers first: the agent goes on with that, and the session says so.
    assert!(other.choose(&session, &request.id, "yes"));
    let steps = steps_when(&updates, |steps| !steps.is_empty());
    assert_eq!(steps[0].text, "You chose \u{201c}Yes\u{201d}");
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!((done.says.as_str(), done.request), ("I was told yes.", None));
    // This device's answer comes too late, and is told so.
    device.choose(&session, &request.id, "no");
    assert_eq!(refused(&updates), "That has already been answered.");
}

#[test]
fn saying_no_is_an_answer_the_agent_hears() {
    let (_home, _host, device, updates, storefront) = bench("deny");
    device.send("Please allow it", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let request = asked(&updates, &session);
    // Something that is not one of its choices is not an answer, and the session still waits.
    device.choose(&session, &request.id, "maybe");
    assert_eq!(refused(&updates), "That is not one of the choices.");
    device.choose(&session, &request.id, "no");
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "I was told no.");
}

#[test]
fn a_request_goes_with_a_stop_and_with_the_host() {
    let (home, first, device, updates, storefront) = bench("gone");
    device.send("Please allow it", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let request = asked(&updates, &session);
    // Stopped, the session asks for nothing, and an answer has nowhere to go.
    device.stop(&session);
    assert_eq!(ended(&updates, &session, SessionState::Stopped).request, None);
    device.choose(&session, &request.id, "yes");
    assert_eq!(refused(&updates), "That has already been answered.");
    // A request open when the host stops belonged to an agent that is gone: the session is
    // interrupted, and nothing is left to answer.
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
fn an_agent_that_cannot_start_or_goes_is_said_in_the_session() {
    let (home, host, device, updates, storefront) = bench("fail");
    device.send("crash", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    assert_eq!(ended(&updates, &session, SessionState::Stopped).says, "The agent stopped unexpectedly.");
    // A host told to run a program that is not there says which.
    drop(host);
    let missing = Some(vec!["no-such-agent-program".to_owned()]);
    let _host = ternd::start(ternd::Config {
        home,
        pace: std::time::Duration::ZERO,
        agent: missing,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    connected(&updates);
    device.send("Anything", &[], None, None);
    let session = started(&updates);
    let says = ended(&updates, &session, SessionState::Stopped).says;
    assert!(says.starts_with("`no-such-agent-program` could not be started"), "{says}");
}

#[test]
fn a_session_with_no_project_gets_a_folder_of_its_own() {
    let (home, _host, device, updates, _storefront) = bench("scratch");
    device.send("Nowhere in particular", &[], None, None);
    let session = started(&updates);
    let full = message(&updates);
    assert!(full.contains(&format!("in `{}` with 0 more", session.0)), "{full}");
    assert!(home.join("scratch").join(&session.0).is_dir());
    assert!(ended(&updates, &session, SessionState::Done).projects.is_empty());
}

#[test]
fn a_session_looked_at_and_left_is_settled_until_it_goes_on() {
    let (_home, _host, device, updates, storefront) = bench("settle");
    device.send("slow", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    // A session that is still going cannot be settled: saying so changes nothing.
    assert!(device.settle(&session));
    device.stop(&session);
    assert!(!ended(&updates, &session, SessionState::Stopped).settled);
    device.settle(&session);
    let settled = sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && known.settled));
    assert_eq!(settled[0].state, SessionState::Stopped);
    // Every device hears it, and a device that connects later finds it settled.
    let (_late, late_updates) = common::device(&_home);
    assert!(sessions_when(&late_updates, |sessions| !sessions.is_empty())[0].settled);
    // Saying more brings it back.
    device.send("Go on", &[], Some(&session), None);
    let again = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.state == SessionState::Running)
    });
    assert!(!again[0].settled);
}

#[test]
fn a_question_about_selected_words_carries_them_to_the_agent() {
    let (_home, _host, device, updates, storefront) = bench("about");
    device.send("First", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    device.send("How was that measured?", &[], Some(&session), Some("turn 1 of a new session"));
    // The timeline keeps what was said and what it was about, apart.
    let steps = steps_when(&updates, |steps| steps.iter().any(|step| step.by == By::Person));
    let said = steps.last().unwrap();
    assert_eq!(
        (said.text.as_str(), said.about.as_deref()),
        ("How was that measured?", Some("turn 1 of a new session"))
    );
    // The agent was sent the words as a quotation, then the question.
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
}

#[test]
fn an_agent_that_predicts_nothing_is_asked_what_comes_next_and_none_of_it_shows() {
    let (_home, _host, device, updates, storefront) = bench("fallback");
    device.send("Be quiet about what comes next", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let steps = steps_when(&updates, |steps| steps.len() == 3);
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.next, None);
    // Having heard no prediction, the host asked for one, and keeps the answer without its quotes.
    assert_eq!(offered(&updates, &session), "Run the tests again");
    // The question and its answer are no part of the session: no step, no message, still done.
    while let Ok(update) = updates.recv_timeout(std::time::Duration::from_millis(400)) {
        match update {
            Update::Steps { steps: later, .. } => assert_eq!(later, steps),
            Update::Message { text, .. } => panic!("the hidden answer showed: {text}"),
            Update::Sessions(sessions) => assert_eq!(sessions[0].state, SessionState::Done),
            _ => {}
        }
    }
    // Going on, the session carries on from its own turn, not from the question.
    device.send("And then?", &[], Some(&session), None);
    let full = until(&updates, |update| match update {
        Update::Message { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert!(full.contains("turn 2 of a new session"), "{full}");
}

/// Git in `folder`, as a person with a name would run it.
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

/// One request for a result's page on the host's router, and all that came back.
fn get(address: &str, path: &str, headers: &[(&str, &str)]) -> String {
    send("GET", address, path, headers)
}

#[test]
fn what_a_turn_changed_is_the_sessions_changes_and_the_host_serves_them() {
    let home = home("changes");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    // A repository with a commit, and something of the person's own not yet committed.
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = repo.canonicalize().unwrap();
    git(&repo, &["init", "--quiet"]);
    std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\n").unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "-m", "first"]);
    std::fs::write(repo.join("mine.txt"), "the person's own, from before\n").unwrap();
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // A turn that changes nothing leaves no Changes, and there is nothing to open.
    device.send("What is in here?", std::slice::from_ref(&project.id), None, None);
    let session = started(&updates);
    assert_eq!(ended(&updates, &session, SessionState::Done).changes, None);
    device.open_changes(&session);
    assert_eq!(refused(&updates), "That session has changed no files.");

    // A turn that changes files: the session says how many, where, and in which turn.
    assert!(device.send("Please note it", &[], Some(&session), None));
    let changed =
        sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && known.changes.is_some()));
    let changes = changed.into_iter().find(|known| known.id == session).unwrap().changes.unwrap();
    assert_eq!((changes.turn, changes.files, changes.projects), (2, 2, vec!["tide-tables".to_owned()]));
    ended(&updates, &session, SessionState::Done);
    // The person's repository is as they left it, but for what the agent did in it.
    assert_eq!(git(&repo, &["log", "--oneline"]).lines().count(), 1);
    assert_eq!(git(&repo, &["status", "--porcelain"]), "M tides.csv\n?? mine.txt\n?? notes.txt");
    assert_eq!(git(&repo, &["for-each-ref", "--format=%(refname)", "refs/tern"]).lines().count(), 4);

    // The host serves them: a key for a cookie, the page, then what the page asks for.
    device.open_changes(&session);
    let (address, openers, opener) = until(&updates, |update| match update {
        Update::Opened { session: of, url, openers, opener } if *of == session => {
            Some((url.clone(), openers.clone(), opener.clone()))
        }
        _ => None,
    });
    // With the address, where else they open on the host's screen. Nothing is chosen yet.
    let offered: Vec<_> = openers.iter().map(|opener| (opener.id.as_str(), opener.name.as_str())).collect();
    assert_eq!((offered, opener), (vec![("browser", "Browser"), ("quill", "Quill")], None));
    let opened =
        get(&address, address.split_once("/open/").map(|(_, key)| format!("/open/{key}")).unwrap().as_str(), &[]);
    assert!(opened.starts_with("HTTP/1.1 303"), "{opened}");
    let cookie = opened.lines().find_map(|line| line.strip_prefix("Set-Cookie: ")).unwrap().split(';').next().unwrap();
    let page = get(&address, "/", &[("Cookie", cookie)]);
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("<title>Changes</title>"), "{page}");
    let token = page.split("data-token=\"").nth(1).unwrap().split('"').next().unwrap().to_owned();
    let asking = [("Cookie", cookie), ("X-Tern-Token", token.as_str())];
    let turns = json(&get(&address, "/api/turns", &asking));
    assert_eq!(turns["title"], "What is in here?");
    assert_eq!(turns["turns"].as_array().unwrap().len(), 1);
    let turn = &turns["turns"][0];
    assert_eq!((turn["turn"].as_u64(), turn["said"].as_str()), (Some(2), Some("Please note it")));
    assert_eq!(turn["projects"][0]["name"], "tide-tables");
    // What the person had changed before the turn is not the turn's.
    let files = serde_json::json!([
        { "path": "notes.txt", "how": "added", "added": 1, "removed": 0 },
        { "path": "tides.csv", "how": "changed", "added": 2, "removed": 1 },
    ]);
    assert_eq!(turn["projects"][0]["files"], files);
    let diff = json(&get(&address, "/api/diff?turn=2&at=0&path=tides.csv", &asking));
    let lines = serde_json::json!([
        ["place", "@@ -1,3 +1,4 @@"],
        ["", "day,high"],
        ["", "mon,04:12"],
        ["removed", "tue,05:03"],
        ["added", "tue,05:10"],
        ["added", "wed,05:51"],
    ]);
    assert_eq!(diff, serde_json::json!({ "lines": lines, "cut": false }));
    // Asking without what only the page was told gets nothing.
    assert!(get(&address, "/api/turns", &[("Cookie", cookie)]).starts_with("HTTP/1.1 403"));

    // The page names the editor a file would open in, and asks for one to be opened there:
    // the host starts the editor on that file, where it first differs.
    assert_eq!(turns["editor"], serde_json::json!({ "id": "quill", "name": "Quill" }));
    let opened = || std::fs::read_to_string(home.join("opened.txt")).unwrap_or_default();
    let open = "/api/do/open?turn=2&at=0&path=tides.csv";
    assert!(get(&address, open, &asking).starts_with("HTTP/1.1 405"));
    assert_eq!(json(&send("POST", &address, open, &asking)), serde_json::json!({ "opened": "Quill" }));
    let asked = common::eventually(|| Some(opened()).filter(|asked| asked.lines().count() >= 3));
    let lines: Vec<&str> = asked.lines().collect();
    assert_eq!(lines[..2], [repo.to_str().unwrap(), "--goto"]);
    assert_eq!(lines[2], format!("{}:3", repo.join("tides.csv").display()));
    // A file the turn did not change is not opened, whatever is asked for.
    assert!(send("POST", &address, "/api/do/open?turn=2&at=0&path=mine.txt", &asking).starts_with("HTTP/1.1 404"));
    // From a device: everything the turn changed, in the editor chosen, which the host remembers.
    assert!(device.does(tern_proto::Call::OpenIn { session: session.clone(), opener: "quill".into() }));
    let asked = common::eventually(|| Some(opened()).filter(|asked| asked.lines().count() >= 7));
    let lines: Vec<&str> = asked.lines().collect();
    assert_eq!(lines[3..5], [repo.to_str().unwrap(), "--goto"]);
    assert_eq!(lines[5], format!("{}:1", repo.join("notes.txt").display()));
    assert_eq!(lines[6], format!("{}:3", repo.join("tides.csv").display()));
    device.open_changes(&session);
    let chosen = until(&updates, |update| match update {
        Update::Opened { opener, .. } => Some(opener.clone()),
        _ => None,
    });
    assert_eq!(chosen.as_deref(), Some("quill"));
    // Somewhere the host did not offer is nowhere.
    device.does(tern_proto::Call::OpenIn { session: session.clone(), opener: "typewriter".into() });
    assert_eq!(refused(&updates), "This host cannot open things there.");

    // A later turn that changes files is the one the session then shows, and both can be read.
    assert!(device.send("And note it again", &[], Some(&session), None));
    let later = sessions_when(&updates, |sessions| {
        sessions
            .iter()
            .any(|known| known.id == session && known.changes.as_ref().is_some_and(|changes| changes.turn == 3))
    });
    assert_eq!(later.into_iter().find(|known| known.id == session).unwrap().changes.unwrap().files, 2);
    ended(&updates, &session, SessionState::Done);
    let turns = json(&get(&address, "/api/turns", &asking));
    let said: Vec<_> = turns["turns"].as_array().unwrap().iter().map(|turn| turn["said"].as_str().unwrap()).collect();
    assert_eq!(said, ["And note it again", "Please note it"]);
}
