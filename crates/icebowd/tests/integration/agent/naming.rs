//! Agent-reported session naming (`session_info_update`) across first turns, retries, steers,
//! and follow-up review turns.

use super::*;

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
    assert!(device.send("Review the rounding, call it Review tax totals", &[], Some(&session), None));
    until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 2") => Some(()),
        _ => None,
    });
    assert_eq!(ended(&updates, &session, SessionState::Done).title, "Tax totals");

    // A session whose first turn never emitted a title keeps its opening title on later turns too.
    assert!(device.send("Design team creation Canvas", std::slice::from_ref(&storefront.id), None, None));
    let unnamed = started_after(&updates, &[&session]);
    assert!(device.watch(&unnamed));
    assert_eq!(ended(&updates, &unnamed, SessionState::Done).title, "Design team creation Canvas");
    assert!(device.send("Review this change, call it Review team creation Canvas design", &[], Some(&unnamed), None));
    until(&updates, |update| match update {
        Update::Message { session: of, text, .. } if *of == unnamed && text.contains("turn 2") => Some(()),
        _ => None,
    });
    assert_eq!(ended(&updates, &unnamed, SessionState::Done).title, "Design team creation Canvas");

    // Steering during turn 1 must not rename the session either.
    assert!(device.send("slow", std::slice::from_ref(&storefront.id), None, None));
    let steered = started_after(&updates, &[&session, &unnamed]);
    assert!(device.watch(&steered));
    steps_when(&updates, |steps| steps.iter().any(|step| step.text.contains("sleep 600")));
    assert!(device.send("Review this, call it Review slow run", &[], Some(&steered), None));
    until(&updates, |update| match update {
        Update::Message { session: of, text, .. } if *of == steered && text.contains("Heard while working") => Some(()),
        _ => None,
    });
    assert_eq!(ended(&updates, &steered, SessionState::Done).title, "slow");
}

#[test]
fn a_first_turn_retry_names_an_unnamed_session_and_keeps_an_already_named_one() {
    let (_home, _host, device, updates, storefront) = bench("named-retry");

    // First turn crashes before emitting a title: the automatic retry must still be able to name it.
    assert!(device.send(
        "Build the canvas, crash\nretry-name: Team creation Canvas design",
        std::slice::from_ref(&storefront.id),
        None,
        None,
    ));
    let unnamed = started(&updates);
    let retried_unnamed = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == unnamed && known.turns >= 2 && known.state == SessionState::Done)
    })
    .into_iter()
    .find(|known| known.id == unnamed)
    .unwrap();
    assert_eq!(retried_unnamed.title, "Team creation Canvas design");

    // First turn emits a title before crashing: the automatic retry must keep that title.
    assert!(device.send(
        "retry-name: Retried canvas title\n\nBuild the canvas, crash, call it Team creation Canvas design",
        std::slice::from_ref(&storefront.id),
        None,
        None,
    ));
    let named = started(&updates);
    let retried_named = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == named && known.turns >= 2 && known.state == SessionState::Done)
    })
    .into_iter()
    .find(|known| known.id == named)
    .unwrap();
    assert_eq!(retried_named.title, "Team creation Canvas design");
}
