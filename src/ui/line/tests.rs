use super::*;

#[test]
fn a_dropped_file_is_where_its_address_says_on_this_system() {
    assert_eq!(dropped("https://example.com/notes.txt"), None);
    if cfg!(windows) {
        let path = dropped("file:///C:/Users/ada/tide%20notes.txt");
        assert_eq!(path, Some(PathBuf::from(r"C:\Users\ada\tide notes.txt")));
    } else {
        assert_eq!(dropped("file:///Users/ada/tide%20notes.txt"), Some(PathBuf::from("/Users/ada/tide notes.txt")));
        assert_eq!(dropped("file://localhost/tmp/a.txt"), Some(PathBuf::from("/tmp/a.txt")));
    }
}

fn paste(text: &str, files: Vec<PastedFile>, uris: Vec<String>) -> PasteEvent {
    let mut paste = PasteEvent::new(text);
    paste.files = files;
    paste.uris = uris;
    paste
}

#[test]
fn a_paste_brings_its_words_or_its_files_and_not_a_picture_of_its_words() {
    let shot = || PastedFile::image(vec![0x89, b'P', b'N', b'G']);
    let (words, given) = pasted(&paste("High water at 04:12", Vec::new(), Vec::new()));
    assert_eq!(words.as_deref(), Some("High water at 04:12"));
    assert!(given.is_empty());
    let (words, given) = pasted(&paste("", vec![shot()], Vec::new()));
    assert_eq!(words, None);
    assert_eq!(given.made.len(), 1);
    let (words, given) = pasted(&paste("mon\t04:12", vec![shot()], Vec::new()));
    assert_eq!(words.as_deref(), Some("mon\t04:12"));
    assert!(given.is_empty());
    let (words, given) = pasted(&paste("https://example.com/chart.png", vec![shot()], Vec::new()));
    assert_eq!(words, None);
    assert_eq!(given.made.len(), 1);
    let uri = if cfg!(windows) { "file:///C:/tide%20notes.txt" } else { "file:///tmp/tide%20notes.txt" };
    let (words, given) = pasted(&paste("tide notes.txt", Vec::new(), vec![uri.to_owned()]));
    assert_eq!(words, None);
    assert_eq!(given.found, dropped(uri).into_iter().collect::<Vec<_>>());
    let document = PastedFile::new("tides.pdf", "application/pdf", b"%PDF".to_vec());
    let (words, given) = pasted(&paste("tides.pdf", vec![document], Vec::new()));
    assert_eq!(words, None);
    assert_eq!(given.made.len(), 1);
}

#[test]
fn a_long_model_name_on_a_phone_shrinks_inside_the_line_without_pushing_send_out() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::Pick;

    #[component]
    fn PhoneLine() -> impl IntoElement {
        let options = move || {
            vec![
                Choosable {
                    key: "model".into(),
                    name: "Model".into(),
                    category: "model".into(),
                    says: "Gemini 4 Neon Ultra Long Preview Name".into(),
                    own: false,
                    default_value: "neon".into(),
                    choices: vec![Pick {
                        key: "neon".into(),
                        name: "Gemini 4 Neon Ultra Long Preview Name".into(),
                        about: "".into(),
                    }],
                    chosen: "neon".into(),
                },
                Choosable {
                    key: "reasoning".into(),
                    name: "Thinking".into(),
                    category: "thought_level".into(),
                    says: "High".into(),
                    own: false,
                    default_value: "high".into(),
                    choices: vec![Pick { key: "high".into(), name: "High".into(), about: "".into() }],
                    chosen: "high".into(),
                },
            ]
        };
        let agent = AgentMenu {
            takers: Vec::new,
            on_take: |_: &SharedString| {},
            title: || "Agent".into(),
            options,
            on_open: || {},
            on_choose: |_: &SharedString, _: &SharedString| {},
            on_pick_model: |_: &SharedString, _: &SharedString, _: &SharedString| {},
            pinned: Vec::new,
            on_pin: |_: &SharedString, _: &SharedString| {},
        }
        .build(|| "Antigravity".into());
        let line = Line {
            draft: signal(String::new()),
            quotes: signal(Vec::new()),
            predicts: || None,
            asks: || "Say what you want\u{2026}",
            field: LineField::default(),
            ready: || true,
            on_send: |_| {},
            talk: None,
            stop: None,
            over: Vec::new(),
            has_files: None,
            on_files: None,
            on_choose_files: None,
            takes_return: None,
            naming: None,
            picture_at: None,
            spell_check: None,
        }
        .build(Some(add_menu(|| vec![Adding::Photos, Adding::Files], |_| {})), Some(agent), None::<View>)
        .test_id("the-line");
        view().w_full().p_4().child(line)
    }

    for width in [390.0_f32, 320.0_f32] {
        let mut config = EngineConfig::new(Root::of::<PhoneLine>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(width), Points(800.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:the-line").unwrap();
        let line = app.screen().layout("id:the-line").unwrap().unwrap().bounds;
        let send = app.screen().layout("label:Send").unwrap().unwrap().bounds;
        assert!(
            send.origin.x.0 + send.size.width.0 <= line.origin.x.0 + line.size.width.0 + 0.5,
            "width={width}: send ({send:?}) overflowed line ({line:?})"
        );
    }
}

#[test]
fn on_ipad_software_return_adds_a_new_line_and_magic_keyboard_enter_sends() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn IpadLine() -> impl IntoElement {
        let draft = signal(String::new());
        let sent = signal(String::new());
        let field = LineField::default();
        field.focus();
        let line = Line {
            draft,
            quotes: signal(Vec::new()),
            predicts: || Some(SharedString::from("Run the tests")),
            asks: || "Say what you want\u{2026}",
            field,
            ready: || true,
            on_send: move |words| sent.set(words),
            talk: None,
            stop: None,
            over: Vec::new(),
            has_files: None,
            on_files: None,
            on_choose_files: None,
            takes_return: None,
            naming: None,
            picture_at: None,
            spell_check: None,
        }
        .build(None::<View>, None::<View>, None::<View>);
        view()
            .w_full()
            .p_4()
            .child(line)
            .child(text(move || format!("focused:{}", field.is_focused())))
            .child(text(move || format!("draft:{}", draft.get().replace('\n', "|"))))
            .child(text(move || format!("sent:{}", sent.get().replace('\n', "|"))))
    }

    let mut config = EngineConfig::new(Root::of::<IpadLine>());
    config.environment.os = Os::Ios;
    config.viewport = Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:line").unwrap();
    app.wait_for("text:focused:true").unwrap();

    // Tab on Magic Keyboard accepts the ghost suggestion on iPad.
    app.press_key("tab").unwrap();
    app.wait_for("text:draft:Run the tests").unwrap();
    app.wait_for("text:sent:").unwrap();

    // Software keyboard Return (entering "\n" through the sink) inserts a new line instead of sending.
    app.type_text("id:line", "\nnow").unwrap();
    app.wait_for("text:draft:Run the tests|now").unwrap();
    app.wait_for("text:sent:").unwrap();

    // Shift+Enter on Magic Keyboard also inserts a new line instead of sending.
    app.press_key("shift+enter").unwrap();
    app.press_keys(&["p", "l", "s"]).unwrap();
    app.wait_for("text:draft:Run the tests|now|pls").unwrap();
    app.wait_for("text:sent:").unwrap();

    // Plain Enter on Magic Keyboard sends the multiline draft.
    app.press_key("enter").unwrap();
    app.wait_for("text:sent:Run the tests|now|pls").unwrap();
}

#[test]
fn an_offer_already_listed_takes_its_plugins_logo_when_it_arrives() {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::icons::{Emblem, Icon, ProviderLogo};

    #[component]
    fn Offers() -> impl IntoElement {
        let known = signal(false);
        let offers = move || {
            let emblem = if known.get() { Emblem::Logo(ProviderLogo::Linear) } else { Icon::Plugin.into() };
            vec![Offer { key: "linear".into(), emblem, title: "@linear:".into(), under: "Issues".into() }]
        };
        let choosing = Choosing { at: || 0, by: |_: isize| {}, field: LineField::default() };
        view()
            .child(nsh_base::button().test_id("learn").on_press(move || known.set(true)).child(text("Learn")))
            .child(offer_list(|| "Point at".into(), offers, choosing, |_: &SharedString| {}))
    }

    // A logo is the one thing in a row that is 14 square and clips, as its tile rounds its corners.
    let logo_corner = |app: &Headless| {
        let nodes = app.screen().layout_nodes();
        let logo = nodes.iter().find(|n| n.clips && n.bounds.size == Size::new(Points(14.0), Points(14.0)));
        logo.map(|n| n.corners[0].0)
    };

    let mut app = Headless::start(EngineConfig::new(Root::of::<Offers>())).unwrap();
    app.wait_for("text:@linear:").unwrap();
    assert_eq!(logo_corner(&app), None, "a glyph has no tile");

    app.press("id:learn").unwrap();
    app.settle();
    let corner = logo_corner(&app).expect("the row shows the logo");
    assert!((corner - 7.0 * 14.0 / 30.0).abs() < 0.01, "as round for its size as a tile of 30: {corner}");
}

#[test]
fn on_ipad_software_return_picks_the_chosen_mention_instead_of_adding_a_line() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::icons::Icon;

    #[component]
    fn IpadMentions() -> impl IntoElement {
        let draft = signal(String::new());
        let sent = signal(String::new());
        let field = LineField::default();
        field.focus();
        let asking = move || draft.with(|draft| draft.rsplit(' ').next().is_some_and(|word| word.starts_with('@')));
        let offers = move || {
            if asking() {
                vec![Offer {
                    key: "codex".into(),
                    emblem: Icon::At.into(),
                    title: "@codex".into(),
                    under: "Codex".into(),
                }]
            } else {
                Vec::new()
            }
        };
        let pick = move || {
            draft.update(|draft| {
                let kept = draft.rsplit_once(' ').map_or("", |(kept, _)| kept).to_owned();
                *draft = format!("{kept} @codex ").trim_start().to_owned();
            });
        };
        let over = offer_list(
            || "Point at".into(),
            offers,
            Choosing { at: || 0, by: |_: isize| {}, field },
            move |_: &SharedString| pick(),
        );
        let line = Line {
            draft,
            quotes: signal(Vec::new()),
            predicts: || None,
            asks: || "Say what you want\u{2026}",
            field,
            ready: || true,
            on_send: move |words| sent.set(words),
            talk: None,
            stop: None,
            over: vec![over.into_element()],
            has_files: None,
            on_files: None,
            on_choose_files: None,
            takes_return: Some(Box::new(move || {
                let asked = untracked(asking);
                if asked {
                    pick();
                }
                asked
            })),
            naming: None,
            picture_at: None,
            spell_check: None,
        }
        .build(None::<View>, None::<View>, None::<View>);
        view()
            .w_full()
            .p_4()
            .child(line)
            .child(text(move || format!("focused:{}", field.is_focused())))
            .child(text(move || format!("draft:{}", draft.get().replace('\n', "|"))))
            .child(text(move || format!("sent:{}", sent.get().replace('\n', "|"))))
    }

    let mut config = EngineConfig::new(Root::of::<IpadMentions>());
    config.environment.os = Os::Ios;
    config.viewport = Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:line").unwrap();
    app.wait_for("text:focused:true").unwrap();

    app.type_text("id:line", "ask @co").unwrap();
    app.wait_for("text:@codex").unwrap();

    // Software keyboard Return (entering "\n" through the sink) picks the offer, adding no line.
    app.type_text("id:line", "\n").unwrap();
    app.wait_for("text:draft:ask @codex ").unwrap();
    app.wait_for("text:sent:").unwrap();

    // With no offers up, software Return goes back to adding a new line.
    app.type_text("id:line", "\nnow").unwrap();
    app.wait_for("text:draft:ask @codex |now").unwrap();
    app.wait_for("text:sent:").unwrap();
}

#[test]
fn phone_line_toggles_voice_dictation_and_keeps_dictated_draft_for_send() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn VoiceLine() -> impl IntoElement {
        let draft = signal(String::new());
        let listening = signal(false);
        let voice_level = signal(0.6_f32);
        let sent = signal(String::new());
        let line = Line {
            draft,
            quotes: signal(Vec::new()),
            predicts: || None,
            asks: || "Say what you want\u{2026}",
            field: LineField::default(),
            ready: || true,
            on_send: move |words| sent.set(words),
            talk: Some(Talk {
                on_talk: Box::new(move || {
                    if listening.get_untracked() {
                        listening.set(false);
                    } else {
                        listening.set(true);
                    }
                }),
                listening,
                level: voice_level,
                waits: Box::new(|| None),
            }),
            stop: None,
            over: Vec::new(),
            has_files: None,
            on_files: None,
            on_choose_files: None,
            takes_return: None,
            naming: None,
            picture_at: None,
            spell_check: None,
        }
        .build(None::<View>, None::<View>, None::<View>);
        view()
            .w_full()
            .p_4()
            .child(line)
            .child(
                nsh_base::button()
                    .accessibility_label(|| Some("Speak".into()))
                    .on_press(move || {
                        draft.set("run the tests".to_owned());
                    })
                    .child(text("Speak")),
            )
            .child(text(move || format!("sent:{}", sent.get())))
    }

    let mut config = EngineConfig::new(Root::of::<VoiceLine>());
    config.environment.os = Os::Ios;
    config.viewport = Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("label:Talk").unwrap();

    // While listening with an empty draft, only the Done live pill is shown (no ambiguous Stop/Send).
    app.press("label:Talk").unwrap();
    app.wait_for("label:Stop listening").unwrap();
    app.wait_for("text:Done").unwrap();
    assert!(app.screen().layout("label:Send").unwrap().is_none());

    // Once words arrive, Send appears beside the live pill.
    app.press("label:Speak").unwrap();
    app.wait_for("label:Send").unwrap();
    app.wait_for("label:Stop listening").unwrap();

    // Pressing the live pill stops dictation and keeps the dictated draft.
    app.press("label:Stop listening").unwrap();
    app.wait_for("label:Send").unwrap();
    app.wait_for("label:Talk").unwrap();

    let talk = app.screen().layout("label:Talk").unwrap().unwrap().bounds;
    let send = app.screen().layout("label:Send").unwrap().unwrap().bounds;
    assert!((talk.size.width.0 - send.size.width.0).abs() < 0.5, "Talk ({talk:?}) and Send ({send:?}) share width");
    assert!((talk.size.height.0 - send.size.height.0).abs() < 0.5, "Talk ({talk:?}) and Send ({send:?}) share height");
    assert!(
        (talk.origin.y.0 - send.origin.y.0).abs() < 0.5,
        "Talk ({talk:?}) and Send ({send:?}) share vertical alignment"
    );
    let gap = send.origin.x.0 - (talk.origin.x.0 + talk.size.width.0);
    assert!((gap - 8.0).abs() < 0.5, "expected 8pt gap between Talk and Send, got {gap}");

    app.press("label:Send").unwrap();
    app.wait_for("text:sent:run the tests").unwrap();
}

#[test]
fn phone_voice_task_spawned_from_talk_press_survives_talk_button_unmount() {
    use std::sync::{Mutex, OnceLock};

    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static TX_SLOT: OnceLock<Mutex<Option<tokio::sync::mpsc::UnboundedSender<crate::voice::Event>>>> = OnceLock::new();
    let slot = TX_SLOT.get_or_init(|| Mutex::new(None));
    *slot.lock().unwrap() = None;

    #[component]
    fn AsyncVoiceLine() -> impl IntoElement {
        let draft = signal(String::new());
        let listening = signal(false);
        let voice_level = signal(0.0_f32);
        let line = Line {
            draft,
            quotes: signal(Vec::new()),
            predicts: || None,
            asks: || "Say what you want\u{2026}",
            field: LineField::default(),
            ready: || true,
            on_send: |_| {},
            talk: Some(Talk {
                on_talk: Box::new(move || {
                    if listening.get_untracked() {
                        if let Some(tx) = TX_SLOT.get().and_then(|m| m.lock().unwrap().clone()) {
                            let _ = tx.send(crate::voice::Event::Final("hello from iphone".to_owned()));
                            let _ = tx.send(crate::voice::Event::Stopped);
                        }
                        return;
                    }
                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                    *TX_SLOT.get().unwrap().lock().unwrap() = Some(tx);
                    // Spawn without explicitly capturing an outer owner — Line must run `on_talk`
                    // under its own stable owner so unmounting the Talk button does not cancel it.
                    drop(spawn(async move {
                        while let Some(ev) = rx.recv().await {
                            match ev {
                                crate::voice::Event::Started => listening.set(true),
                                crate::voice::Event::Downloading { .. } => {}
                                crate::voice::Event::Level(level) => voice_level.set(level),
                                crate::voice::Event::Partial(text) => draft.set(text),
                                crate::voice::Event::Final(text) => {
                                    draft.set(text);
                                    listening.set(false);
                                }
                                crate::voice::Event::Stopped => {
                                    listening.set(false);
                                    break;
                                }
                                crate::voice::Event::ChosenFailed { .. } | crate::voice::Event::Error(_) => break,
                            }
                        }
                    }));
                }),
                listening,
                level: voice_level,
                waits: Box::new(|| None),
            }),
            stop: None,
            over: Vec::new(),
            has_files: None,
            on_files: None,
            on_choose_files: None,
            takes_return: None,
            naming: None,
            picture_at: None,
            spell_check: None,
        }
        .build(None::<View>, None::<View>, None::<View>);
        view()
            .w_full()
            .p_4()
            .child(line)
            .child(text(move || format!("level:{:.1}", voice_level.get())))
            .child(text(move || format!("draft:{}", draft.get())))
    }

    let mut config = EngineConfig::new(Root::of::<AsyncVoiceLine>());
    config.environment.os = Os::Ios;
    config.viewport = Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("label:Talk").unwrap();

    app.press("label:Talk").unwrap();
    let tx = loop {
        if let Some(tx) = slot.lock().unwrap().clone() {
            break tx;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };

    // Started unmounts the Talk button (`show_commit` flips false while draft is empty).
    tx.send(crate::voice::Event::Started).unwrap();
    app.wait_for("label:Stop listening").unwrap();

    // Subsequent Level and Partial events must still arrive on the spawned task!
    tx.send(crate::voice::Event::Level(0.8)).unwrap();
    app.wait_for("text:level:0.8").unwrap();
    tx.send(crate::voice::Event::Partial("hello".to_owned())).unwrap();
    app.wait_for("text:draft:hello").unwrap();

    // A single press on Done finishes cleanly and updates to the Final transcript.
    app.press("label:Stop listening").unwrap();
    app.wait_for("text:draft:hello from iphone").unwrap();
    app.wait_for("label:Talk").unwrap();
}

#[test]
fn phone_talk_beside_stop_matches_stop_size_and_fits_narrow_width() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::Pick;

    #[component]
    fn RunningPhoneLine() -> impl IntoElement {
        let options = move || {
            vec![Choosable {
                key: "model".into(),
                name: "Model".into(),
                category: "model".into(),
                says: "Gemini 4 Neon Ultra Long Preview Name".into(),
                own: false,
                default_value: "neon".into(),
                choices: vec![Pick {
                    key: "neon".into(),
                    name: "Gemini 4 Neon Ultra Long Preview Name".into(),
                    about: "".into(),
                }],
                chosen: "neon".into(),
            }]
        };
        let agent = AgentMenu {
            takers: Vec::new,
            on_take: |_: &SharedString| {},
            title: || "Agent".into(),
            options,
            on_open: || {},
            on_choose: |_: &SharedString, _: &SharedString| {},
            on_pick_model: |_: &SharedString, _: &SharedString, _: &SharedString| {},
            pinned: Vec::new,
            on_pin: |_: &SharedString, _: &SharedString| {},
        }
        .build(|| "Antigravity".into());
        let line = Line {
            draft: signal(String::new()),
            quotes: signal(Vec::new()),
            predicts: || None,
            asks: || "Say what you want\u{2026}",
            field: LineField::default(),
            ready: || true,
            on_send: |_| {},
            talk: Some(Talk {
                on_talk: Box::new(|| {}),
                listening: signal(false),
                level: signal(0.0_f32),
                waits: Box::new(|| None),
            }),
            stop: Some(Stop { going: Box::new(|| true), on_stop: Box::new(|| {}) }),
            over: Vec::new(),
            has_files: None,
            on_files: None,
            on_choose_files: None,
            takes_return: None,
            naming: None,
            picture_at: None,
            spell_check: None,
        }
        .build(Some(add_menu(|| vec![Adding::Photos, Adding::Files], |_| {})), Some(agent), None::<View>)
        .test_id("the-line");
        view().w_full().p_4().child(line)
    }

    for width in [390.0_f32, 320.0_f32] {
        let mut config = EngineConfig::new(Root::of::<RunningPhoneLine>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(width), Points(800.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Talk").unwrap();
        app.wait_for("label:Stop").unwrap();
        let line = app.screen().layout("id:the-line").unwrap().unwrap().bounds;
        let talk = app.screen().layout("label:Talk").unwrap().unwrap().bounds;
        let stop = app.screen().layout("label:Stop").unwrap().unwrap().bounds;
        assert!(
            (talk.size.width.0 - 44.0).abs() < 0.5 && (talk.size.height.0 - 44.0).abs() < 0.5,
            "width={width}: Talk ({talk:?}) should be a 44x44pt touch target"
        );
        assert!(
            (talk.size.width.0 - stop.size.width.0).abs() < 0.5
                && (talk.size.height.0 - stop.size.height.0).abs() < 0.5,
            "width={width}: Talk ({talk:?}) should match Stop ({stop:?})"
        );
        assert!(
            stop.origin.x.0 + stop.size.width.0 <= line.origin.x.0 + line.size.width.0 + 0.5,
            "width={width}: Stop ({stop:?}) overflowed line ({line:?})"
        );
    }
}

#[test]
fn bare_files_enable_send_without_text() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn FileLine() -> impl IntoElement {
        let draft = signal(String::new());
        let has_files = signal(false);
        let sent = signal(0_u64);
        let field = LineField::default();
        field.focus();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let line = Line {
                draft,
                quotes: signal(Vec::new()),
                predicts: || None,
                asks: || "Say what you want\u{2026}",
                field,
                ready: || true,
                on_send: move |words: String| {
                    assert!(words.is_empty());
                    sent.update(|count| *count += 1);
                },
                talk: None,
                stop: None,
                over: Vec::new(),
                has_files: Some(Box::new(move || has_files.get())),
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(None::<View>, None::<View>, None::<View>);
            view()
                .w_full()
                .p_4()
                .child(line)
                .child(
                    nsh_base::button()
                        .accessibility_label(|| Some("Attach".into()))
                        .on_press(move || has_files.set(true))
                        .child(text("Attach")),
                )
                .child(text(move || format!("sent:{}", sent.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<FileLine>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(800.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:line").unwrap();

    // Without files or text, Send is disabled and pressing Enter does nothing.
    assert!(app.press("label:Send").is_err(), "Send is disabled without text or files");
    app.press_key("enter").unwrap();
    app.wait_for("text:sent:0").unwrap();

    // Once a file is attached, pressing Send sends with empty text.
    app.press("label:Attach").unwrap();
    app.press("label:Send").unwrap();
    app.wait_for("text:sent:1").unwrap();

    // Pressing Enter in the focused field also sends bare files.
    app.press_key("enter").unwrap();
    app.wait_for("text:sent:2").unwrap();
}

#[test]
fn desktop_clicking_tab_hint_and_double_clicking_blank_composer_accept_prediction() {
    use std::time::Duration;

    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn DesktopPredictionLine() -> impl IntoElement {
        let draft = signal(String::new());
        let sent = signal(String::new());
        let field = LineField::default();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let line = Line {
                draft,
                quotes: signal(Vec::new()),
                predicts: || Some(SharedString::from("Looks good, run the full test suite and commit.")),
                asks: || "Say what you want\u{2026}",
                field,
                ready: || true,
                on_send: move |words| sent.set(words),
                talk: None,
                stop: None,
                over: Vec::new(),
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(None::<View>, None::<View>, None::<View>)
            .test_id("the-line");
            view()
                .w_full()
                .p_4()
                .child(line)
                .child(
                    nsh_base::button()
                        .accessibility_label(|| Some("Clear draft".into()))
                        .on_press(move || draft.set(String::new()))
                        .child(text("Clear draft")),
                )
                .child(text(move || format!("focused:{}", field.is_focused())))
                .child(text(move || format!("draft:{}", draft.get())))
                .child(text(move || format!("sent:{}", sent.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<DesktopPredictionLine>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(800.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("label:Use suggestion").unwrap();
    app.wait_for("text:\u{21e5} Tab").unwrap();

    // The desktop Tab hint sits inline to the right of the ghost text inside the Line.
    let line_bounds = app.screen().layout("id:the-line").unwrap().unwrap().bounds;
    let ghost_bounds =
        app.screen().layout("text:Looks good, run the full test suite and commit.").unwrap().unwrap().bounds;
    let hint_bounds = app.screen().layout("label:Use suggestion").unwrap().unwrap().bounds;
    assert!(
        hint_bounds.origin.x.0 >= ghost_bounds.origin.x.0 + ghost_bounds.size.width.0 - 0.5,
        "Tab hint ({hint_bounds:?}) should sit to the right of ghost text ({ghost_bounds:?})"
    );
    assert!(
        hint_bounds.origin.x.0 + hint_bounds.size.width.0 <= line_bounds.origin.x.0 + line_bounds.size.width.0 + 0.5,
        "Tab hint ({hint_bounds:?}) overflowed line ({line_bounds:?})"
    );

    // A single click in the blank composer focuses it without accepting the prediction.
    let click_point = Point::new(Points(24.0), Points(10.0));
    app.press_at("text:\u{200b}", click_point).unwrap();
    app.wait_for("text:focused:true").unwrap();
    app.wait_for("text:draft:").unwrap();
    app.wait_for("label:Use suggestion").unwrap();

    // Single-clicking the Tab hint accepts the prediction and keeps focus in the composer.
    app.press("label:Use suggestion").unwrap();
    app.wait_for("text:draft:Looks good, run the full test suite and commit.").unwrap();
    app.wait_for("text:focused:true").unwrap();
    app.wait_for_gone("label:Use suggestion", Duration::from_secs(2)).unwrap();

    // Clear back to blank so the ghost prediction reappears, then double-click the blank
    // composer to accept it.
    app.press("label:Clear draft").unwrap();
    app.wait_for("label:Use suggestion").unwrap();
    app.wait_for("text:draft:").unwrap();

    app.press_at("text:\u{200b}", click_point).unwrap();
    app.press_at("text:\u{200b}", click_point).unwrap();
    app.wait_for("text:draft:Looks good, run the full test suite and commit.").unwrap();
    app.wait_for("text:focused:true").unwrap();
    app.wait_for_gone("label:Use suggestion", Duration::from_secs(2)).unwrap();

    // Enter sends the accepted prediction.
    app.press_key("enter").unwrap();
    app.wait_for("text:sent:Looks good, run the full test suite and commit.").unwrap();
}

#[test]
fn sending_accepted_prediction_immediately_switches_to_working_placeholder() {
    use std::time::Duration;

    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn OptimisticSendPredictionLine() -> impl IntoElement {
        let draft = signal(String::new());
        let sending = signal(false);
        let sent = signal(String::new());
        let field = LineField::default();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let line = Line {
                draft,
                quotes: signal(Vec::new()),
                predicts: move || {
                    (!sending.get()).then(|| {
                        SharedString::from("Yes, add the instruction in `told.rs` and fix the subagent labels")
                    })
                },
                asks: move || {
                    if sending.get() { "Say what to do next. It hears you while it works" } else { "Say more\u{2026}" }
                },
                field,
                ready: || true,
                on_send: move |words| {
                    sending.set(true);
                    sent.set(words);
                },
                talk: None,
                stop: None,
                over: Vec::new(),
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(None::<View>, None::<View>, None::<View>);
            view().w_full().p_4().child(line).child(text(move || format!("sent:{}", sent.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<OptimisticSendPredictionLine>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(800.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("label:Use suggestion").unwrap();

    // Accept the suggestion and press Enter to send it.
    app.press("label:Use suggestion").unwrap();
    app.wait_for_gone("label:Use suggestion", Duration::from_secs(2)).unwrap();
    app.press_key("enter").unwrap();

    app.wait_for("text:sent:Yes, add the instruction in `told.rs` and fix the subagent labels").unwrap();
    app.wait_for("text:\u{200b}Say what to do next. It hears you while it works").unwrap();
    assert!(
        app.screen().layout("label:Use suggestion").unwrap().is_none(),
        "ghost suggestion must not reappear after sending"
    );
}

#[test]
fn fast_typing_before_enter_does_not_lose_trailing_characters() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn FastSendLine() -> impl IntoElement {
        let draft = signal(String::new());
        let sent = signal(String::new());
        let field = LineField::default();
        field.focus();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let line = Line {
                draft,
                quotes: signal(Vec::new()),
                predicts: || None,
                asks: || "Say what you want\u{2026}",
                field,
                ready: || true,
                on_send: move |words| sent.set(words),
                talk: None,
                stop: None,
                over: Vec::new(),
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(None::<View>, None::<View>, None::<View>);
            view()
                .w_full()
                .p_4()
                .child(line)
                .child(text(move || format!("draft:{}", draft.get())))
                .child(text(move || format!("sent:{}", sent.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<FastSendLine>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(800.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:line").unwrap();

    // Type the first part and let it settle, then type the final characters and Enter
    // in one coalesced burst (faster than the engine's async task turn).
    app.type_text("id:line", "Remove this stri").unwrap();
    app.wait_for("text:draft:Remove this stri").unwrap();
    app.press_keys(&["n", "g", "enter"]).unwrap();
    app.wait_for("text:sent:Remove this string").unwrap();
    app.wait_for("text:draft:").unwrap();

    // Typing an entire message and pressing Enter in a single burst must send every character.
    app.press_keys(&["h", "e", "l", "l", "o", "enter"]).unwrap();
    app.wait_for("text:sent:hello").unwrap();
    app.wait_for("text:draft:").unwrap();

    // Backspace edits coalesced with typing and Enter must also flush before sending.
    app.press_keys(&["t", "e", "s", "x", "backspace", "t", "enter"]).unwrap();
    app.wait_for("text:sent:test").unwrap();
    app.wait_for("text:draft:").unwrap();

    // A follow-up burst right after send must not lose its leading or trailing characters.
    app.press_keys(&["n", "e", "x", "t", "enter"]).unwrap();
    app.wait_for("text:sent:next").unwrap();
    app.wait_for("text:draft:").unwrap();
}

#[test]
fn tv_remote_preset_shows_remote_right_hint_on_ghost_prediction() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::{
        keybindings::{Keybindings, KeybindingsConfig, Preset},
        plugins::tv_remote::{TV_REMOTE_PRESET_KEY, TvRemoteConfig, TvRemotePlugin},
    };

    #[component]
    fn RemoteHintLine() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig::default());
        let remote = TvRemotePlugin::new(kb);
        remote.set_active(true, TvRemoteConfig::default());
        kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
        let draft = signal(String::new());
        let field = LineField::default();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            provide_context(kb);
            let line = Line {
                draft,
                quotes: signal(Vec::new()),
                predicts: || Some(SharedString::from("Yes, fix it and add a regression test.")),
                asks: || "Say what you want\u{2026}",
                field,
                ready: || true,
                on_send: |_| {},
                talk: None,
                stop: None,
                over: Vec::new(),
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(None::<View>, None::<View>, None::<View>);
            view().w_full().p_4().child(line).child(
                nsh_base::button()
                    .test_id("use-default-preset")
                    .on_press(move || kb.set_preset(Preset::Default))
                    .child(text("DefaultPreset")),
            )
        })
    }

    let mut config = EngineConfig::new(Root::of::<RemoteHintLine>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(800.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("label:Use suggestion").unwrap();
    app.wait_for("text:\u{25b6}").unwrap();

    app.press("id:use-default-preset").unwrap();
    app.wait_for("text:\u{21e5} Tab").unwrap();
}

#[test]
fn phone_capsule_matches_tools_dock_height_with_external_plus_and_compact_actions() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::layout::{BarButton, capsule, capsule_button};

    #[component]
    fn CapsulePhoneLine() -> impl IntoElement {
        let high_ctx = signal(false);
        let tools = view()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                capsule([
                    BarButton::new("t-settings", Icon::Settings, "gearshape", || "Settings".into(), || {}),
                    BarButton::new("t-gh", Icon::PullRequest, "arrow.triangle.pull", || "GitHub".into(), || {}),
                    BarButton::new("t-computer", Icon::Computer, "display", || "Computer".into(), || {}),
                    BarButton::new("t-quota", Icon::Gauge, "gauge.medium", || "Quota".into(), || {}),
                ])
                .test_id("tools-capsule"),
            )
            .child(view().test_id("tools-fab").child(capsule_button(BarButton::new(
                "t-new",
                Icon::Compose,
                "square.and.pencil",
                || "New session".into(),
                || {},
            ))));
        let plus = PhoneComposerMenu {
            ways: || vec![Adding::Photos, Adding::Files],
            on_add: |_| {},
            takers: Vec::new,
            on_take: |_: &SharedString| {},
            on_pick_model: |_: &SharedString, _: &SharedString, _: &SharedString| {},
            title: || "For this session".into(),
            options: Vec::new,
            on_open: || {},
            on_choose: |_: &SharedString, _: &SharedString| {},
            folders: || None,
            on_open_folders: || {},
            context: move || {
                Some(ContextSnapshot {
                    used: if high_ctx.get() { 164_000 } else { 40_000 },
                    size: 200_000,
                    cost_micro: None,
                    currency: None,
                    tokens: None,
                    compactions: 0,
                    working: true,
                })
            },
            on_compact: |_, _| {},
            team: || None,
            on_toggle_team: || {},
            on_add_team_member: |_| {},
        }
        .build();
        let line = Line {
            draft: signal(String::new()),
            quotes: signal(Vec::new()),
            predicts: || None,
            asks: || "Say what to do next\u{2026}",
            field: LineField::default(),
            ready: || true,
            on_send: |_| {},
            talk: Some(Talk {
                on_talk: Box::new(|| {}),
                listening: signal(false),
                level: signal(0.0_f32),
                waits: Box::new(|| None),
            }),
            stop: Some(Stop { going: Box::new(|| true), on_stop: Box::new(|| {}) }),
            over: Vec::new(),
            has_files: None,
            on_files: None,
            on_choose_files: None,
            takes_return: None,
            naming: None,
            picture_at: None,
            spell_check: None,
        }
        .build_capsule(Some(plus), None::<View>, None::<View>)
        .test_id("the-line");
        view().w_full().p_4().gap_4().child(tools).child(line).child(
            nsh_base::button()
                .test_id("raise-context")
                .on_press(move || high_ctx.set(true))
                .child(text("Raise context")),
        )
    }

    for (os, width) in [(Os::Ios, 390.0_f32), (Os::Ios, 375.0_f32), (Os::Ios, 320.0_f32), (Os::Android, 360.0_f32)] {
        let mut config = EngineConfig::new(Root::of::<CapsulePhoneLine>());
        config.environment.os = os;
        config.viewport = Size::new(Points(width), Points(800.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:tools-capsule").unwrap();
        app.wait_for("id:tools-fab").unwrap();
        app.wait_for("id:phone-composer-capsule").unwrap();
        app.wait_for("id:capsule-plus").unwrap();
        app.wait_for("label:Talk").unwrap();
        app.wait_for("label:Stop").unwrap();

        let tools_capsule = app.screen().layout("id:tools-capsule").unwrap().unwrap().bounds;
        let tools_fab = app.screen().layout("id:tools-fab").unwrap().unwrap().bounds;
        let whole = app.screen().layout("id:the-line").unwrap().unwrap().bounds;
        let capsule_box = app.screen().layout("id:phone-composer-capsule").unwrap().unwrap().bounds;
        let plus = app.screen().layout("id:capsule-plus").unwrap().unwrap().bounds;
        let talk = app.screen().layout("label:Talk").unwrap().unwrap().bounds;
        let stop = app.screen().layout("label:Stop").unwrap().unwrap().bounds;

        let expected_h = if os == Os::Ios { 52.0 } else { 58.0 };
        let expected_action = if os == Os::Ios { 38.0 } else { 42.0 };
        assert!(
            (tools_capsule.size.height.0 - expected_h).abs() < 0.5
                && (tools_fab.size.height.0 - expected_h).abs() < 0.5,
            "os={os:?}: tools dock should be {expected_h}pt tall, got pill={tools_capsule:?} fab={tools_fab:?}"
        );
        assert!(
            (whole.size.height.0 - tools_capsule.size.height.0).abs() < 0.5
                && (capsule_box.size.height.0 - tools_capsule.size.height.0).abs() < 0.5,
            "os={os:?} width={width}: input capsule should match tools height ({expected_h}pt), got whole={whole:?} capsule={capsule_box:?}"
        );
        assert!(
            (plus.origin.y.0 - capsule_box.origin.y.0).abs() < 0.5,
            "os={os:?} width={width}: + ({plus:?}) and input capsule ({capsule_box:?}) should share top/bottom edges"
        );
        assert!(
            (plus.size.width.0 - expected_h).abs() < 0.5 && (plus.size.height.0 - expected_h).abs() < 0.5,
            "os={os:?} width={width}: external + should match {expected_h}x{expected_h}pt tools height, got {plus:?}"
        );
        assert!(
            plus.origin.x.0 + plus.size.width.0 < capsule_box.origin.x.0,
            "external + ({plus:?}) must sit outside to the left of capsule ({capsule_box:?})"
        );
        assert!(
            (talk.size.width.0 - expected_action).abs() < 0.5
                && (talk.size.height.0 - expected_action).abs() < 0.5
                && (stop.size.width.0 - expected_action).abs() < 0.5
                && (stop.size.height.0 - expected_action).abs() < 0.5,
            "os={os:?} width={width}: Talk ({talk:?}) and Stop ({stop:?}) should be matching {expected_action}pt circles"
        );
        assert!(
            stop.origin.x.0 + stop.size.width.0 <= capsule_box.origin.x.0 + capsule_box.size.width.0 + 0.5,
            "os={os:?} width={width}: Stop ({stop:?}) overflowed capsule ({capsule_box:?})"
        );
        assert!(
            app.screen().layout("id:capsule-plus-alert").unwrap().is_none(),
            "context dot must stay hidden below 70%"
        );
        app.press("id:raise-context").unwrap();
        app.wait_for("id:capsule-plus-alert").unwrap();
    }
}

#[test]
fn phone_capsule_voice_dictation_keeps_tools_height_and_sends() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn CapsuleVoiceLine() -> impl IntoElement {
        let draft = signal(String::new());
        let listening = signal(false);
        let sent = signal(String::new());
        let line = Line {
            draft,
            quotes: signal(Vec::new()),
            predicts: || None,
            asks: || "Say more\u{2026}",
            field: LineField::default(),
            ready: || true,
            on_send: move |words| sent.set(words),
            talk: Some(Talk {
                on_talk: Box::new(move || listening.update(|v| *v = !*v)),
                listening,
                level: signal(0.5_f32),
                waits: Box::new(|| None),
            }),
            stop: None,
            over: Vec::new(),
            has_files: None,
            on_files: None,
            on_choose_files: None,
            takes_return: None,
            naming: None,
            picture_at: None,
            spell_check: None,
        }
        .build_capsule(None::<View>, None::<View>, None::<View>);
        view()
            .w_full()
            .p_4()
            .child(line)
            .child(
                nsh_base::button()
                    .test_id("dictate-words")
                    .on_press(move || draft.set("ship it".to_owned()))
                    .child(text("Dictate")),
            )
            .child(text(move || format!("sent:{}", sent.get())))
    }

    let mut config = EngineConfig::new(Root::of::<CapsuleVoiceLine>());
    config.environment.os = Os::Ios;
    config.viewport = Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("label:Talk").unwrap();

    app.press("label:Talk").unwrap();
    app.wait_for("label:Stop listening").unwrap();
    let capsule = app.screen().layout("id:phone-composer-capsule").unwrap().unwrap().bounds;
    assert!(
        (capsule.size.height.0 - 52.0).abs() <= 1.0,
        "capsule height must stay 52pt while listening, got {capsule:?}"
    );

    app.press("id:dictate-words").unwrap();
    app.wait_for("label:Send").unwrap();
    app.press("label:Stop listening").unwrap();
    app.press("label:Send").unwrap();
    app.wait_for("text:sent:ship it").unwrap();
}

#[test]
fn a_sidecars_quote_reads_without_markup_while_others_stay_as_written() {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn SidecarQuoteLine() -> impl IntoElement {
        let quotes = signal(vec![
            Quote::sidecar("codex", "**Request changes** on [PR #884](https://github.com/tacshi/Icebow/pull/884)."),
            Quote::from("[Canvas `deploy-board`]: 2 * 3 * 4"),
        ]);
        view().w_full().p_4().child(quotes_going(quotes))
    }

    let mut config = EngineConfig::new(Root::of::<SidecarQuoteLine>());
    config.viewport = Size::new(Points(600.0), Points(200.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:Request changes on PR #884.").unwrap();
    app.wait_for("label:Quoted: @codex: Request changes on PR #884.").unwrap();
    app.wait_for("text:\u{201c}[Canvas `deploy-board`]: 2 * 3 * 4\u{201d}").unwrap();
}

#[test]
fn phone_capsule_quote_banner_is_concentric_and_aligned_with_capsule_actions() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn QuotedCapsuleLine() -> impl IntoElement {
        let quotes = signal(vec![Quote {
            words: "Committed `331dc907` on `w24` (rebased cleanly onto origin/main)".to_owned(),
            reply: String::new(),
        }]);
        let line = Line {
            draft: signal(String::new()),
            quotes,
            predicts: || None,
            asks: || "Ask about this\u{2026}",
            field: LineField::default(),
            ready: || true,
            on_send: |_| {},
            talk: Some(Talk {
                on_talk: Box::new(|| {}),
                listening: signal(false),
                level: signal(0.0_f32),
                waits: Box::new(|| None),
            }),
            stop: None,
            over: Vec::new(),
            has_files: None,
            on_files: None,
            on_choose_files: None,
            takes_return: None,
            naming: None,
            picture_at: None,
            spell_check: None,
        }
        .build_capsule(None::<View>, None::<View>, None::<View>);
        view().w_full().p_4().child(line)
    }

    for (os, width, expected_h, expected_action, expected_inset) in
        [(Os::Ios, 390.0_f32, 52.0_f32, 38.0_f32, 7.0_f32), (Os::Android, 360.0_f32, 58.0_f32, 42.0_f32, 8.0_f32)]
    {
        let mut config = EngineConfig::new(Root::of::<QuotedCapsuleLine>());
        config.environment.os = os;
        config.viewport = Size::new(Points(width), Points(844.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:phone-composer-capsule").unwrap();
        app.wait_for("label:Ask without this").unwrap();
        app.wait_for("label:Talk").unwrap();

        let capsule = app.screen().layout("id:phone-composer-capsule").unwrap().unwrap().bounds;
        let quote = app.screen().layout("label:/^Quoted:/").unwrap().unwrap().bounds;
        let dismiss = app.screen().layout("label:Ask without this").unwrap().unwrap().bounds;
        let talk = app.screen().layout("label:Talk").unwrap().unwrap().bounds;

        // Quote pill is symmetrically inset from top, left, and right inside the outer capsule
        // (1pt border + capsule_inset()), preventing corners from bleeding across the outer curve.
        let left_inset = quote.origin.x.0 - capsule.origin.x.0;
        let right_inset = (capsule.origin.x.0 + capsule.size.width.0) - (quote.origin.x.0 + quote.size.width.0);
        let top_inset = quote.origin.y.0 - capsule.origin.y.0;
        assert!(
            (left_inset - expected_inset).abs() < 0.5
                && (right_inset - expected_inset).abs() < 0.5
                && (top_inset - expected_inset).abs() < 0.5,
            "os={os:?}: quote ({quote:?}) must sit symmetrically inset by {expected_inset}pt inside capsule ({capsule:?}); got L={left_inset}, R={right_inset}, T={top_inset}"
        );
        assert!(
            (quote.size.height.0 - expected_action).abs() < 0.5,
            "os={os:?}: quote pill height ({}) must match capsule action ({expected_action}pt)",
            quote.size.height.0
        );
        assert!(
            (dismiss.size.width.0 - expected_action).abs() < 0.5
                && (dismiss.size.height.0 - expected_action).abs() < 0.5,
            "os={os:?}: quote close button ({dismiss:?}) must match {expected_action}x{expected_action}pt"
        );
        let dismiss_cx = dismiss.origin.x.0 + dismiss.size.width.0 / 2.0;
        let talk_cx = talk.origin.x.0 + talk.size.width.0 / 2.0;
        assert!(
            (dismiss_cx - talk_cx).abs() < 0.5,
            "os={os:?}: quote close center ({dismiss_cx}) must align with Talk center ({talk_cx})"
        );

        // Dismissing the quote collapses the capsule cleanly back to its single-row height.
        app.press("label:Ask without this").unwrap();
        app.wait_for_gone("label:Ask without this", std::time::Duration::from_secs(2)).unwrap();
        let collapsed = app.screen().layout("id:phone-composer-capsule").unwrap().unwrap().bounds;
        assert!(
            (collapsed.size.height.0 - expected_h).abs() < 0.5,
            "os={os:?}: collapsed capsule height must return to {expected_h}pt, got {collapsed:?}"
        );
    }
}

#[test]
fn a_computer_shows_talk_beside_send_and_says_while_it_can_not_be_used() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn DesktopLine() -> impl IntoElement {
        let waits = signal(Some(SharedString::from("It's still getting ready (40%).")));
        let pressed = signal(0);
        let line = move || {
            Line {
                draft: signal("Fix the build".to_owned()),
                quotes: signal(Vec::new()),
                predicts: || None,
                asks: || "Say what you want\u{2026}",
                field: LineField::default(),
                ready: || true,
                on_send: |_| {},
                talk: Some(Talk {
                    on_talk: Box::new(move || {
                        pressed.update(|pressed| *pressed += 1);
                        waits.set(None);
                    }),
                    listening: signal(false),
                    level: signal(0.0_f32),
                    waits: Box::new(move || waits.get()),
                }),
                stop: None,
                over: Vec::new(),
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(None::<View>, None::<View>, None::<View>)
        };
        let presses = move || text(move || format!("pressed:{}", pressed.get()));
        nsh_core::element::desktop::window()
            .id("main")
            .open(true)
            .content(move || view().size_full().p_4().child(line()).child(presses()))
    }

    for os in [Os::MacOs, Os::Windows] {
        let mut config = EngineConfig::new(Root::of::<DesktopLine>());
        config.environment.os = os;
        config.viewport = Size::new(Points(1000.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Send").unwrap();
        // It can still be pressed, which says what else there is to do.
        app.press("label:Talk \u{00b7} It's still getting ready (40%).").unwrap();
        app.wait_for("text:pressed:1").unwrap();
        app.wait_for("label:Talk").unwrap();
    }
}
