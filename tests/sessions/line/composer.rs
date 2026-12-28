//! Composing in the Line: attachments (drag-and-drop, `+` picker, gallery), agent options,
//! to-dos above the line, drafts, `/` slash commands, steering, and queued messages.

use crate::*;

#[test]
fn files_dropped_on_the_line_go_with_what_is_said() -> Result<(), String> {
    let bench = Bench::new("attach");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_for("id:inbox")?;
    app.wait_for(PLUS)?;
    let desk = bench.home.join("desk");
    std::fs::create_dir_all(&desk).unwrap();
    std::fs::write(desk.join("tide notes.txt"), "High water at 04:12.\n").unwrap();
    let dropped = || vec![file_address(&desk.join("tide notes.txt"))];
    app.drop_files(LINE, dropped())?;
    app.wait_for("label:Attached: tide notes.txt")?;
    app.press("label:Take off tide notes.txt")?;
    app.wait_for_gone("label:Attached: tide notes.txt", GONE)?;
    app.drop_files(LINE, dropped())?;
    app.drop_files(LINE, dropped())?;
    app.wait_for("label:Attached: tide notes.txt")?;
    assert_eq!(app.screen().count("label:Attached: tide notes.txt")?, 1);
    std::fs::write(desk.join("chart.png"), b"PNG, though not a real one").unwrap();
    app.drop_files(LINE, vec![file_address(&desk.join("chart.png"))])?;
    app.wait_for("label:Attached: chart.png")?;
    std::fs::create_dir_all(desk.join("photos")).unwrap();
    app.drop_files(LINE, vec![file_address(&desk.join("photos"))])?;
    app.wait_for("label:Attached: photos")?;
    say(&mut app, "Read what I attached")?;
    app.wait_for(FOLDED)?;
    app.press(FOLDED)?;
    app.wait_for("text:/^Attached tide notes\\.txt, chart\\.png and photos$/")?;
    app.wait_for_gone("label:Attached: tide notes.txt", GONE)?;
    app.wait_for("label:Sent: tide notes.txt")?;
    app.wait_for("label:Sent: photos")?;
    assert_eq!(app.screen().count("label:Sent: chart.png")?, 0, "a picture shows as itself");
    app.wait_for("id:files-button")?;
    app.press("id:files-button")?;
    app.wait_for("id:files-surface >> label:Attached, 3")?;
    app.press("id:files-surface >> label:Attached, 3")?;
    app.wait_for("label:Save tide notes.txt")?;
    app.wait_for("label:Picture: chart.png")?;
    assert_eq!(app.screen().count("label:/^Picture: /")?, 1);
    app.wait_for("text:/desk[/\\\\]photos$/")?;
    assert_eq!(app.screen().count("label:Save photos")?, 0);
    Ok(())
}

#[test]
fn what_the_host_does_not_take_is_back_in_the_line_with_what_went_along() -> Result<(), String> {
    let bench = Bench::new("not-sent");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_for(PLUS)?;
    let desk = bench.home.join("desk");
    std::fs::create_dir_all(&desk).unwrap();
    let notes = desk.join("tide notes.txt");
    std::fs::write(&notes, "High water at 04:12.\n").unwrap();
    app.drop_files(LINE, vec![file_address(&notes)])?;
    app.wait_for("label:Attached: tide notes.txt")?;
    std::fs::remove_file(&notes).unwrap();
    say(&mut app, "Read the tide notes")?;
    app.wait_for("text:/tide notes\\.txt is not there to attach\\. What you said is back in the line\\.$/")?;
    app.wait_for("Read the tide notes")?;
    app.wait_for("label:Attached: tide notes.txt")?;
    assert_eq!(app.screen().count("text:/^Nothing was done/")?, 0, "no session began");
    std::fs::write(&notes, "High water at 04:12.\n").unwrap();
    app.press("label:Send")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for_gone("label:Attached: tide notes.txt", GONE)?;
    Ok(())
}

#[test]
fn the_plus_attaches_files_and_a_folder_on_the_computer() -> Result<(), String> {
    use nsh_core::file_dialog::{FileRequest, OpenDialogKind};
    let bench = Bench::new("plus");
    let _host = bench.host_with_agent();
    let desk = bench.home.join("desk");
    std::fs::create_dir_all(desk.join("photos")).unwrap();
    std::fs::write(desk.join("tide notes.txt"), "High water at 04:12.\n").unwrap();
    std::fs::write(desk.join("tide table.csv"), "day,high\nmon,04:12\n").unwrap();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.on_open_dialog(vec![desk.join("tide notes.txt")])?;
    app.press(PLUS)?;
    app.wait_for("label:Attach a folder")?;
    assert_eq!(app.screen().count("label:Attach photos and videos")?, 0);
    app.press("label:Attach files")?;
    app.wait_for("label:Attached: tide notes.txt")?;
    app.on_open_dialog(vec![desk.join("photos")])?;
    app.press(PLUS)?;
    app.press("label:Attach a folder")?;
    app.wait_for("label:Attached: photos")?;
    let asked = |app: &Headless, kind: OpenDialogKind| {
        let of = |request: &&FileRequest| matches!(request, FileRequest::OpenDialog(dialog) if dialog.kind == kind);
        app.screen().file_requests().iter().filter(of).count()
    };
    assert_eq!((asked(&app, OpenDialogKind::Files), asked(&app, OpenDialogKind::Folders)), (1, 1));
    app.on_open_dialog(vec![desk.join("tide table.csv")])?;
    app.type_text(LINE, "Compare these")?;
    app.press_key("mod+u")?;
    app.wait_for("label:Attached: tide table.csv")?;
    Ok(())
}

#[test]
fn the_plus_attaches_photos_and_videos_from_the_gallery_on_a_phone() -> Result<(), String> {
    use nsh_core::{EventKind, EventPayload, JsonValue, MountItem, NodeId, file_dialog::FileRequest};
    use std::sync::Arc;
    let bench = Bench::new("gallery-video");
    let _host = bench.host_with_agent();
    let gallery = bench.home.join("gallery");
    std::fs::create_dir_all(&gallery).unwrap();
    let shot = gallery.join("IMG_0348.jpg");
    let clip = gallery.join("IMG_0349.MOV");
    std::fs::write(&shot, b"JPEG, though not a real one").unwrap();
    std::fs::write(&clip, b"QuickTime clip bytes").unwrap();
    let attach_menu: Arc<Mutex<Option<(NodeId, JsonValue)>>> = Arc::default();
    let seen = Arc::clone(&attach_menu);
    let mut app = bench.touch(PHONE);
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ComponentProps { id, props } = item {
                let is_attach = props.iter().any(|(k, v)| {
                    &**k == "accessibilityLabel" && v.as_ref().and_then(JsonValue::as_str) == Some("More actions")
                });
                if is_attach && let Some((_, Some(items))) = props.iter().find(|(k, _)| &**k == "items") {
                    *seen.lock().unwrap() = Some((*id, items.clone()));
                }
            }
        }
    });
    app.wait_for("Nothing here yet")?;
    compose(&mut app)?;
    let (attach, menu_items) = attach_menu.lock().unwrap().clone().ok_or("no More actions system menu mounted")?;
    assert!(
        menu_items.to_string().contains("Photos and videos"),
        "expected Photos and videos in system menu: {menu_items}"
    );
    app.on_open_dialog(vec![shot, clip])?;
    app.engine().control().dispatch_event(
        attach,
        EventKind::NativeEvent,
        EventPayload::Native { name: "select".into(), data: JsonValue::from("attach:photos") },
    );
    app.wait_for("label:Attached: IMG_0348.jpg")?;
    app.wait_for("label:Attached: IMG_0349.MOV")?;
    app.wait_for("text:/^MOV \u{00b7} 20 bytes$/")?;
    let offered_video = app.screen().file_requests().iter().any(|request| match request {
        FileRequest::OpenDialog(dialog) => dialog.filters.iter().any(|filter| {
            filter.extensions.iter().any(|ext| ext == "mov") && filter.extensions.iter().any(|ext| ext == "jpg")
        }),
        _ => false,
    });
    assert!(offered_video, "the gallery picker asks for both photos and videos");
    say(&mut app, "Watch this clip")?;
    app.wait_for(FOLDED)?;
    app.press(FOLDED)?;
    app.wait_for("text:/^Attached IMG_0348\\.jpg and IMG_0349\\.MOV$/")?;
    app.wait_for("label:Sent: IMG_0349.MOV")?;
    assert_eq!(app.screen().count("label:Sent: IMG_0348.jpg")?, 0, "the photo shows as a picture");
    app.press("id:session-more")?;
    app.wait_for("id:files-button")?;
    app.press("id:files-button")?;
    app.wait_for("id:files-surface >> label:Attached, 2")?;
    app.press("id:files-surface >> label:Attached, 2")?;
    app.wait_for("label:Picture: IMG_0348.jpg")?;
    app.wait_for("label:Save IMG_0349.MOV")?;
    Ok(())
}

#[test]
fn the_agents_own_settings_are_listed_before_its_first_session_and_are_chosen_in_settings() -> Result<(), String> {
    let bench = Bench::new("options");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.press("id:settings >> text:/^Agents$/")?;
    app.wait_for("label:Model: Default")?;
    app.wait_for("label:Mode: Ask first")?;
    assert_eq!(app.screen().count("text:/shows here once Icebow has heard from it/")?, 0);
    app.press("label:Model: Default")?;
    app.wait_for("text:/^Slower, for hard work$/")?;
    assert_eq!(app.screen().count("text:/^As it is/")?, 0);
    app.press("label:Model: Large")?;
    app.wait_for_gone("text:/^Slower, for hard work$/", GONE)?;
    app.wait_for("label:Model: Large")?;
    assert_eq!(app.screen().count("label:Model: Default")?, 0);
    Ok(())
}

#[test]
fn a_session_chooses_among_its_agents_settings_from_the_line() -> Result<(), String> {
    let bench = Bench::new("per-session");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    app.press("label:New session")?;
    app.wait_for(AGENT)?;
    app.press(AGENT)?;
    app.wait_for("text:/^For the next session$/")?;
    assert_eq!(app.screen().count("label:Pinned models")?, 0, "with one agent there is none to choose");
    app.wait_for("label:Default, chosen")?;
    app.wait_for("label:Large")?;
    app.wait_for("label:Mode: Ask first")?;
    app.press("label:Plan only")?;
    app.wait_for("label:Mode: Plan only")?;
    app.press_key("Escape")?;
    say(&mut app, "Plan the next step")?;
    app.wait_for("text:/^Set to: model default, mode plan\\.$/")?;
    app.press(AGENT)?;
    app.wait_for("id:agent-picker")?;
    app.wait_for_gone("text:/^For the next session$/", GONE)?;
    app.wait_for("label:Mode: Plan only")?;
    app.wait_for("label:Large")?;
    Ok(())
}

#[test]
fn new_session_mode_and_model_choices_persist_across_new_sessions_while_plan_stays_one_off() -> Result<(), String> {
    let bench = Bench::new("persist-next-session");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_for(AGENT)?;
    app.press(AGENT)?;
    app.wait_for("text:/^For the next session$/")?;
    app.wait_for("label:Mode: Ask first")?;
    app.press("label:Large")?;
    app.wait_for("label:Large, chosen")?;
    app.press("label:Auto")?;
    app.wait_for("label:Mode: Auto")?;
    app.press_key("Escape")?;
    say(&mut app, "First auto session")?;
    app.wait_for("text:/^Set to: model large, mode auto\\.$/")?;

    // Creating another new session preserves Auto mode and Large model without re-selecting them.
    app.press("label:New session")?;
    app.press(AGENT)?;
    app.wait_for("text:/^For the next session$/")?;
    app.wait_for("label:Large, chosen")?;
    app.wait_for("label:Mode: Auto")?;
    app.press_key("Escape")?;
    say(&mut app, "Second auto session")?;
    app.wait_for("text:/^Set to: model large, mode auto\\.$/")?;

    // Picking Plan only applies to that one new session and returns to Auto afterward.
    app.press("label:New session")?;
    app.press(AGENT)?;
    app.wait_for("text:/^For the next session$/")?;
    app.press("label:Plan only")?;
    app.wait_for("label:Mode: Plan only")?;
    app.press_key("Escape")?;
    say(&mut app, "One-off plan session")?;
    app.wait_for("text:/^Set to: model large, mode plan\\.$/")?;

    app.press("label:New session")?;
    app.press(AGENT)?;
    app.wait_for("text:/^For the next session$/")?;
    app.wait_for("label:Large, chosen")?;
    app.wait_for("label:Mode: Auto")?;
    Ok(())
}

#[test]
fn the_to_dos_of_a_running_turn_sit_above_the_line_and_stay_in_the_turn_once_it_ends() -> Result<(), String> {
    let bench = Bench::new("todos");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Make a plan and go slow")?;
    app.wait_for("id:todos")?;
    app.wait_for("label:/^To-dos, 2 of 3 done. Show the to-dos$/")?;
    app.wait_for("text:/^Run the tests$/")?;
    app.press("label:/^To-dos, 2 of 3 done/")?;
    app.wait_for("text:/^Fix the Tuesday times$/")?;
    app.press(STOP)?;
    app.wait_for("Stopped by you.")?;
    app.wait_for("label:/^To-dos, 2 of 3 done. Show the to-dos$/")?;
    app.wait_for("id:todos >> text:/^To-dos$/")?;
    assert_eq!(app.screen().count("id:todos")?, 1, "the turn keeps its to-dos, the dock lets them go");
    Ok(())
}

#[test]
fn the_steps_a_session_was_left_showing_show_again_when_it_is_opened_again() -> Result<(), String> {
    let bench = Bench::new("unfolded");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The first thing")?;
    app.wait_for(FOLDED)?;
    app.press(FOLDED)?;
    app.wait_for("Reading what you asked")?;
    app.press("label:New session")?;
    say(&mut app, "The second thing")?;
    app.wait_for("text:/Icebow heard: “The second thing”/")?;
    app.wait_for(FOLDED)?;
    assert_eq!(app.screen().count("Reading what you asked")?, 0, "the other session's steps stay folded");
    app.press("id:inbox >> The first thing")?;
    app.wait_for("text:/Icebow heard: “The first thing”/")?;
    app.wait_for("Reading what you asked")?;
    app.wait_for("Finding none connected yet")?;
    Ok(())
}

#[test]
fn what_is_typed_stays_with_its_session_and_a_new_session_starts_empty() -> Result<(), String> {
    let bench = Bench::new("unsent");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.type_text(LINE, "Half a thought")?;
    app.press("label:New session")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    assert_eq!(app.screen().count("Half a thought")?, 0, "a new session starts with nothing typed");
    app.type_text(LINE, "Something new")?;
    app.press("id:inbox >> The first thing")?;
    app.wait_for("Half a thought")?;
    assert_eq!(app.screen().count("Something new")?, 0);
    app.press("label:New session")?;
    app.wait_for("Something new")?;
    assert_eq!(app.screen().count("Half a thought")?, 0);
    Ok(())
}

#[test]
fn the_agents_commands_follow_a_slash_and_what_is_said_while_it_works_goes_into_its_turn() -> Result<(), String> {
    let bench = Bench::new("steers");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    app.type_text(LINE, "/re")?;
    app.wait_for("label:Use /review")?;
    assert_eq!(app.screen().count("label:Use /compact")?, 0);
    app.press("label:Use /review")?;
    app.wait_for_gone("label:Use /review", GONE)?;
    say(&mut app, "slow")?;
    app.wait_for("text:/^\\/review slow$/")?;
    app.wait_for(STOP)?;
    say(&mut app, "Then tidy up")?;
    app.wait_for("text:/Heard while working: Then tidy up/")?;
    assert_eq!(app.screen().count("text:/^Next, once this turn ends$/")?, 0);
    assert_eq!(app.screen().count("Then tidy up")?, 1, "what was said sits in the turn it was said in");
    assert_eq!(app.screen().count(FOLDED)?, 3, "the work before what was said and after it fold on either side");
    Ok(())
}

#[test]
fn the_arrow_keys_choose_among_the_agents_commands_and_return_takes_the_chosen_one() -> Result<(), String> {
    let bench = Bench::new("arrows");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    app.type_text(LINE, "/")?;
    app.wait_for("label:Use /review")?;
    for step in ["down", "down", "down", "down", "up"] {
        app.press_key(step)?;
    }
    app.press_key("return")?;
    app.wait_for_gone("label:Use /compact", GONE)?;
    app.type_text(LINE, "the notes")?;
    app.press("label:Send")?;
    app.wait_for("text:/^\\/review the notes$/")?;
    Ok(())
}

/// A host whose one agent can also be asked beside a session.
fn host_to_ask_beside(bench: &Bench) -> icebowd::Running {
    icebowd::start(Config {
        home: bench.home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![icebowd::KnownAgent {
            id: "agy".into(),
            name: "Antigravity".into(),
            command: vec![built("examples/scripted_agent").to_string_lossy().into_owned()],
            found: true,
            listed: None,
        }],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap()
}

#[test]
fn a_question_on_the_side_opens_the_stage_while_the_session_works_on() -> Result<(), String> {
    let bench = Bench::new("btw");
    let _host = host_to_ask_beside(&bench);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Tidy up slowly")?;
    app.wait_for(STOP)?;

    // With nothing to ask and no sidecar to show, it waits for the question.
    app.type_text(LINE, "/btw")?;
    app.wait_for("label:Use /btw")?;
    app.press("label:Send")?;
    app.wait_for("Say what you want to ask after /btw.")?;
    app.type_text(LINE, "why a queue?")?;
    app.press("label:Send")?;
    app.wait_for("id:stage-session-body >> text:/why a queue/")?;
    app.wait_for(STOP)?;

    // The sidecar is still at that one, and hears another as it works.
    app.type_text(LINE, "/btw and why a lock?")?;
    app.press("label:Send")?;
    app.wait_for("id:stage-session-body >> text:/Heard while working: and why a lock/")?;

    // Once there is one, the bare command shows it again.
    app.press("id:sidecar-shortcut-chip")?;
    app.wait_for_gone("id:stage-session-body", GONE)?;
    app.type_text(LINE, "/btw")?;
    app.press("label:Send")?;
    app.wait_for("id:stage-session-body >> text:/why a queue/")?;
    Ok(())
}

#[test]
fn another_question_on_the_side_goes_on_in_the_same_sidecar() -> Result<(), String> {
    let bench = Bench::new("btw-again");
    let _host = host_to_ask_beside(&bench);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    app.type_text(LINE, "/btw why a queue?")?;
    app.press("label:Send")?;
    app.wait_for("id:stage-session-body >> text:/^Looked\\./")?;

    // Another question goes on in the same one.
    app.type_text(LINE, "/btw and why a lock?")?;
    app.press("label:Send")?;
    app.wait_for("id:stage-session-body >> text:/and why a lock/")?;
    assert!(app.screen().count("id:stage-session-body >> text:/why a queue/")? > 0, "it is the same sidecar");

    // Pinned above the Line, it waits for what to ask.
    app.type_text(LINE, "/btw")?;
    app.press("id:offer-pin-btw")?;
    app.press("label:Send")?;
    app.press("id:quick-action-spell-btw")?;
    app.type_text(LINE, "or a channel?")?;
    app.press("label:Send")?;
    app.wait_for("id:stage-session-body >> text:/^or a channel/")?;
    Ok(())
}

#[test]
fn a_question_on_the_side_needs_a_session_and_is_kept_without_one() -> Result<(), String> {
    let bench = Bench::new("btw-nowhere");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.type_text(LINE, "/btw why?")?;
    app.press("label:Send")?;
    app.wait_for("Open a session to ask something on the side.")?;
    app.wait_for("text:/^\\/btw why\\?$/")?;
    app.wait_for("Nothing here yet")?;
    Ok(())
}

#[test]
fn what_is_said_to_an_agent_that_cannot_hear_it_mid_turn_waits_its_turn() -> Result<(), String> {
    let bench = Bench::new("waits");
    let _host = bench.host(1200);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Draft the notes")?;
    app.wait_for(STOP)?;
    say(&mut app, "Then tidy up")?;
    app.wait_for("text:/^Next, once this turn ends$/")?;
    app.press("label:Take back \u{201c}Then tidy up\u{201d}")?;
    app.wait_for_gone("text:/^Next, once this turn ends$/", GONE)?;
    say(&mut app, "Afterwards")?;
    app.wait_for("text:/^Next, once this turn ends$/")?;
    app.press(STOP)?;
    app.wait_for("text:/^Waiting to be sent$/")?;
    app.press("text:/^Send now$/")?;
    app.wait_for_gone("text:/^Waiting to be sent$/", GONE)?;
    app.wait_for("text:/Icebow heard: \u{201c}Afterwards\u{201d}/")?;
    Ok(())
}

#[test]
fn a_queued_attachment_error_is_shown_beside_the_retry_action() -> Result<(), String> {
    let bench = Bench::new("queue-error");
    let _host = bench.host(300);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Draft the notes")?;
    app.wait_for(STOP)?;
    let file = bench.home.join("notes.txt");
    let s1 = bench.session_id(1);
    let followup = icebow_proto::Saying {
        session: Some(s1),
        text: "Read the notes".into(),
        files: vec![file.to_string_lossy().into_owned()],
        ..Default::default()
    };
    let answer = icebow_client::ask_once(&bench.home, icebow_proto::Call::Send(followup))?;
    assert!(answer["held"].is_string());
    app.wait_for("text:/notes.txt is not there to attach/")?;
    app.wait_for("label:Take back “Read the notes”")?;
    std::fs::write(file, "notes").unwrap();
    app.press("text:/^Send now$/")?;
    app.wait_for_gone("text:/notes.txt is not there to attach/", GONE)?;
    app.wait_for("text:/Icebow heard: “Read the notes”/")?;
    Ok(())
}
