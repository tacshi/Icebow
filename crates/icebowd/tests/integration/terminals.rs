use crate::common;

use std::sync::mpsc::Receiver;

use common::{Person, connected, device, home, host};
use icebow_client::Update;
use icebow_proto::{Bytes, Call, Cells, Shell, TerminalId};

fn opened(updates: &Receiver<Update>) -> (Shell, Option<String>) {
    common::until(updates, |update| match update {
        Update::TerminalOpened { shell, tag } => Some((shell.clone(), tag.clone())),
        _ => None,
    })
}

fn listed(updates: &Receiver<Update>, done: impl Fn(&[Shell]) -> bool) -> Vec<Shell> {
    common::until(updates, |update| match update {
        Update::Terminals(shells) if done(shells) => Some(shells.clone()),
        _ => None,
    })
}

fn shown(updates: &Receiver<Update>, terminal: &TerminalId, wanted: &str) -> (String, bool) {
    let (mut said, mut fresh) = (String::new(), false);
    common::until_within(updates, std::time::Duration::from_secs(30), |update| {
        if let Update::Output { terminal: of, data, fresh: again } = update
            && of == terminal
        {
            let data = String::from_utf8_lossy(data);
            if *again {
                said.clear();
                fresh = true;
            }
            said.push_str(&data);
        }
        said.contains(wanted).then_some(())
    });
    (said, fresh)
}

#[test]
fn a_shell_opened_on_one_device_is_shared_with_the_next_and_closed_for_both() {
    let home = home("terminals-shared");
    let _host = host(&home, 10);
    let (first, heard) = device(&home);
    connected(&heard);
    let size = Cells { cols: 100, rows: 30 };
    assert!(first.ask(Call::OpenTerminal { session: None, projects: Vec::new(), size, tag: Some("pane-1".into()) }));
    let (shell, tag) = opened(&heard);
    assert_eq!(tag.as_deref(), Some("pane-1"));
    assert_eq!((shell.cols, shell.rows, shell.ended), (100, 30, None));
    first.ask(Call::Input { terminal: shell.id.clone(), data: Bytes(b"echo icebow-$((6*7))\r".to_vec()) });
    let (said, fresh) = shown(&heard, &shell.id, "icebow-42");
    assert!(fresh, "the first output starts the screen: {said}");

    let (second, also) = device(&home);
    connected(&also);
    let all = listed(&also, |shells| !shells.is_empty());
    assert_eq!(all.iter().map(|known| &known.id).collect::<Vec<_>>(), [&shell.id]);
    second.ask(Call::AttachTerminal { terminal: shell.id.clone() });
    let (replayed, fresh) = shown(&also, &shell.id, "icebow-42");
    assert!(fresh, "{replayed}");

    second.ask(Call::Resize { terminal: shell.id.clone(), size: Cells { cols: 120, rows: 40 } });
    second.ask(Call::Terminals {});
    listed(&also, |shells| shells.iter().any(|known| (known.cols, known.rows) == (120, 40)));

    second.ask(Call::CloseTerminal { terminal: shell.id.clone() });
    listed(&heard, <[Shell]>::is_empty);
    listed(&also, <[Shell]>::is_empty);
}

#[test]
fn acting_on_a_closed_terminal_is_ignored_instead_of_refused() {
    let home = home("terminals-closed");
    let _host = host(&home, 10);
    let (device, heard) = device(&home);
    connected(&heard);
    let size = Cells { cols: 100, rows: 30 };
    assert!(device.ask(Call::OpenTerminal { session: None, projects: Vec::new(), size, tag: None }));
    let (shell, _) = opened(&heard);
    device.ask(Call::CloseTerminal { terminal: shell.id.clone() });
    listed(&heard, <[Shell]>::is_empty);

    // A stale pane or reconnecting device may still act on the terminal it already saw close.
    device.ask(Call::AttachTerminal { terminal: shell.id.clone() });
    device.ask(Call::Input { terminal: shell.id.clone(), data: Bytes(b"ls\r".to_vec()) });
    device.ask(Call::Resize { terminal: shell.id.clone(), size: Cells { cols: 120, rows: 40 } });
    device.ask(Call::CloseTerminal { terminal: shell.id.clone() });
    device.ask(Call::Terminals {});
    let mut refused = Vec::new();
    common::until(&heard, |update| {
        if let Update::Refused(why) = update {
            refused.push(why.clone());
        }
        matches!(update, Update::Terminals(shells) if shells.is_empty()).then_some(())
    });
    assert!(refused.is_empty(), "stale terminal calls must not refuse: {refused:?}");
}

#[test]
fn what_a_program_in_a_shell_copies_reaches_the_device_typing_into_it_as_text() {
    let home = home("terminals-copied");
    let _host = host(&home, 10);
    let (device, heard) = device(&home);
    connected(&heard);
    let size = Cells { cols: 100, rows: 30 };
    assert!(device.ask(Call::OpenTerminal { session: None, projects: Vec::new(), size, tag: None }));
    let (shell, _) = opened(&heard);
    // An OSC 52 copy of "cargo test", as nvim's "+y sends it.
    let copy = match cfg!(windows) {
        true => "[Console]::Write([char]27 + ']52;c;Y2FyZ28gdGVzdA==' + [char]7)\r",
        false => "printf '\\033]52;c;Y2FyZ28gdGVzdA==\\007'\r",
    };
    device.ask(Call::Input { terminal: shell.id.clone(), data: Bytes(copy.as_bytes().to_vec()) });
    let copied = common::until_within(&heard, std::time::Duration::from_secs(30), |update| match update {
        Update::Copied { terminal, text } if *terminal == shell.id => Some(text.clone()),
        _ => None,
    });
    assert_eq!(copied, "cargo test");
    device.ask(Call::CloseTerminal { terminal: shell.id });
}

#[test]
fn a_shell_starts_in_the_first_repository_of_the_projects_chosen() {
    let home = home("terminals-folder");
    let _host = host(&home, 10);
    let (device, heard) = device(&home);
    connected(&heard);
    let notes = home.join("code").join("notes");
    let storefront = home.join("code").join("storefront");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::create_dir_all(storefront.join(".git")).unwrap();
    assert!(device.add_project(notes.to_str().unwrap()));
    assert!(device.add_project(storefront.to_str().unwrap()));
    let projects = common::until(&heard, |update| match update {
        Update::Projects(projects) if projects.len() == 2 => Some(projects.clone()),
        _ => None,
    });
    let projects = projects.into_iter().map(|project| project.id).collect();
    device.ask(Call::OpenTerminal { session: None, projects, size: Cells { cols: 200, rows: 30 }, tag: None });
    let (shell, _) = opened(&heard);
    let folder = std::path::Path::new(&shell.folder);
    assert_eq!(folder.file_name().unwrap(), "storefront", "{}", shell.folder);
    device.ask(Call::CloseTerminal { terminal: shell.id });
}

#[test]
fn a_command_run_from_the_agent_s_words_shows_in_a_terminal_and_the_agent_hears_how_it_ended() {
    let home = home("terminals-run");
    let _host = common::host_with_agent(&home);
    let (device, heard) = device(&home);
    connected(&heard);
    device.ask(Call::Send(icebow_proto::Saying { text: "Look around".into(), ..icebow_proto::Saying::default() }));
    let session = common::until(&heard, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    });
    common::until(&heard, |update| matches!(update, Update::Message { turn: 1, .. }).then_some(()));
    let command = if cfg!(windows) { "Write-Output icebow-$(6*7); exit 3" } else { "echo icebow-$((6*7)); exit 3" };
    let size = Cells { cols: 100, rows: 30 };
    let tag = Some("pane-2".to_owned());
    device.ask(Call::Run { session: session.clone(), command: command.into(), size, tag: tag.clone() });
    let (shell, opened_for) = opened(&heard);
    assert_eq!(opened_for, tag);
    assert_eq!((shell.command.as_deref(), shell.session.as_ref()), (Some(command), Some(&session)));
    let told = common::until_within(&heard, std::time::Duration::from_secs(30), |update| match update {
        Update::Message { text, .. } if text.contains("(Icebow: the person pressed Run") => Some(text.clone()),
        _ => None,
    });
    assert!(told.contains("I ran this, and it failed with exit code 3:"), "{told}");
    assert!(told.contains(command) && told.contains("What it printed:)") && told.contains("icebow-42"), "{told}");
    device.ask(Call::Terminals {});
    listed(&heard, |shells| shells.iter().any(|known| known.id == shell.id && known.ended == Some(3)));
}

#[test]
fn what_the_agent_runs_shows_in_a_terminal_of_its_session_that_takes_no_typing_and_goes_once_it_settles() {
    let home = home("terminals-agent");
    let _host = common::host_with_agent(&home);
    let (device, heard) = device(&home);
    connected(&heard);
    let said = icebow_proto::Saying { text: "Please run the tests".into(), ..icebow_proto::Saying::default() };
    device.ask(Call::Send(said));
    let session = common::until(&heard, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    });
    let agent =
        listed(&heard, |shells| shells.iter().any(|shell| shell.agent)).into_iter().find(|shell| shell.agent).unwrap();
    assert_eq!((agent.session.as_ref(), agent.title.as_str()), (Some(&session), "Agent"));
    device.ask(Call::AttachTerminal { terminal: agent.id.clone() });
    let (shown, _) = shown(&heard, &agent.id, "test tides ... ok");
    assert!(shown.contains("cargo test") && shown.contains("test tides ... ok\r\n"), "{shown:?}");
    device.ask(Call::Input { terminal: agent.id.clone(), data: Bytes(b"ls\r".to_vec()) });
    let refused = common::until(&heard, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.contains("what the agent ran"), "{refused}");
    let (_watcher, seen) = common::device(&home);
    common::sessions_when(&seen, |sessions| {
        sessions.iter().any(|known| known.id == session && known.state == icebow_proto::SessionState::Done)
    });
    device.ask(Call::Settle { session });
    listed(&heard, |shells| shells.iter().all(|shell| !shell.agent));
}

#[test]
fn failed_open_terminal_reports_terminal_failed_for_the_requested_pane() {
    let home = home("terminals-open-failed");
    let _host = host(&home, 10);
    let (device, heard) = device(&home);
    connected(&heard);
    let size = Cells { cols: 100, rows: 30 };
    assert!(device.ask(Call::OpenTerminal {
        session: Some(icebow_proto::SessionId("missing-session".into())),
        projects: Vec::new(),
        size,
        tag: Some("pane-9".into()),
    }));
    let (tag, why) = common::until(&heard, |update| match update {
        Update::TerminalFailed { tag, why } => Some((tag.clone(), why.clone())),
        _ => None,
    });
    assert_eq!(tag.as_deref(), Some("pane-9"));
    assert!(!why.trim().is_empty(), "failure reason should not be empty");
}
