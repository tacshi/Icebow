//! What a session claims for itself alone while its turn runs.

use super::*;

#[test]
fn a_claim_belongs_to_one_session_whatever_its_case_and_spacing_until_its_turn_ends() {
    let (folder, mut store) = fresh("claims");
    let (first, second) = (begun(&mut store, "Run the UI tests"), begun(&mut store, "Take screenshots"));
    let Claimed::Taken(Event::Session { session, .. }) =
        store.claim(&first.id, "iOS  Simulator", None, "UI tests").unwrap()
    else {
        panic!("what nobody holds is taken")
    };
    assert_eq!(session.claims[0].what, "iOS Simulator");
    assert_eq!(session.claims[0].label, None);
    assert!(matches!(store.claim(&first.id, "ios simulator", None, "again").unwrap(), Claimed::Kept(_)));
    let Claimed::By(held) = store.claim(&second.id, " IOS simulator ", None, "screenshots").unwrap() else {
        panic!("what another session holds is not taken")
    };
    assert_eq!(
        (held.session, held.title.as_str(), held.claim.why.as_str()),
        (first.id.clone(), "Run the UI tests", "UI tests")
    );
    store.settle(&first.id, SessionState::Done, "Done").unwrap();
    assert!(store.claims().unwrap().is_empty(), "a claim ends with its turn");
    assert!(matches!(store.claim(&second.id, "iOS simulator", None, "screenshots").unwrap(), Claimed::Taken(_)));
    store.settle(&second.id, SessionState::Done, "Done").unwrap();
    assert!(store.claim(&second.id, "iOS simulator", None, "later").is_err(), "a session holds nothing between turns");
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn a_claim_keeps_its_resolved_display_label_alongside_its_raw_key() {
    let (folder, mut store) = fresh("claims-label");
    let working = begun(&mut store, "Review iOS patches");
    let raw = "simulator 73933C58-B955-4A60-8B13-33B846943398";
    let Claimed::Taken(Event::Session { session, .. }) =
        store.claim(&working.id, raw, Some("iPad Pro 11-inch (M5)"), "UI check").unwrap()
    else {
        panic!("claim should succeed")
    };
    assert_eq!(session.claims[0].what, raw);
    assert_eq!(session.claims[0].label.as_deref(), Some("iPad Pro 11-inch (M5)"));
    assert_eq!(session.claims[0].display(), "iPad Pro 11-inch (M5)");

    let held = store.claims().unwrap();
    assert_eq!(held[0].claim.label.as_deref(), Some("iPad Pro 11-inch (M5)"));

    assert!(store.update_claim_label(&working.id, raw, "iPad Pro 11-inch (M5)").unwrap().is_none());
    let Some(Event::Session { session: updated, .. }) =
        store.update_claim_label(&working.id, raw, "iPad Pro 11-inch (M5) (iOS 26.5)").unwrap()
    else {
        panic!("changing label should emit a session update")
    };
    assert_eq!(updated.claims[0].display(), "iPad Pro 11-inch (M5) (iOS 26.5)");

    let (gone, _) = store.release(&working.id, Some(raw)).unwrap();
    assert_eq!(gone.len(), 1);
    assert_eq!(gone[0].what, raw);
    assert_eq!(gone[0].display(), "iPad Pro 11-inch (M5) (iOS 26.5)");
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn what_was_claimed_is_let_go_when_the_host_starts_again() {
    let (folder, mut store) = fresh("claims-restart");
    let working = begun(&mut store, "Push main");
    assert!(matches!(store.claim(&working.id, "pushing main", None, "release").unwrap(), Claimed::Taken(_)));
    store.interrupt("Interrupted").unwrap();
    assert!(store.claims().unwrap().is_empty());
    assert!(store.summary(&working.id).unwrap().unwrap().claims.is_empty());
    let _ = std::fs::remove_dir_all(folder);
}
