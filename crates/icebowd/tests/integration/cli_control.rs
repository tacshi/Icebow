use crate::common;

use std::time::Duration;

use common::{home, host_with_agent};
use icebow_client::{Host, RunOptions, list_sessions, send_to_session, session_logs, start_session, wait_for_session};
use icebow_proto::SessionState;

#[test]
fn headless_control_api_runs_lists_sends_waits_and_reads_logs() {
    let home = home("cli-control");
    let _host = host_with_agent(&home);
    let host = Host::Here(home.clone());

    let started = start_session(
        &host,
        RunOptions {
            prompt: "First".into(),
            wait: true,
            timeout: Some(Duration::from_secs(15)),
            ..RunOptions::default()
        },
    )
    .unwrap();
    assert_eq!(started.state, SessionState::Done);
    assert!(started.reply.as_deref().is_some_and(|text| !text.is_empty()), "{started:?}");

    let sessions = list_sessions(&host, false).unwrap();
    assert!(sessions.iter().any(|s| s.id == started.session), "{sessions:?}");

    let followup = send_to_session(&host, &started.session, "Second", true, Some(Duration::from_secs(15))).unwrap();
    assert_eq!(followup.session, started.session);
    assert_eq!(followup.state, SessionState::Done);
    assert!(followup.reply.as_deref().is_some_and(|text| !text.is_empty()), "{followup:?}");

    let waited = wait_for_session(&host, &started.session, Some(Duration::from_secs(10))).unwrap();
    assert_eq!(waited.state, SessionState::Done);
    assert_eq!(waited.reply, followup.reply);

    let entries = session_logs(&host, &started.session).unwrap();
    assert!(entries.iter().any(|e| e.role == "user" && e.text == "First"), "{entries:?}");
    assert!(entries.iter().any(|e| e.role == "user" && e.text == "Second"), "{entries:?}");
    assert!(entries.iter().any(|e| e.role == "assistant"), "{entries:?}");
}
