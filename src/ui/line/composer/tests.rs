use super::*;

fn round(text: &str) -> String {
    let schema = as_typed().schema().clone();
    let doc = MarkdownFormat::new(MarkdownNames::default()).parse(&schema, text).unwrap();
    markdown_of(&doc)
}

#[test]
fn what_is_typed_is_sent_as_typed_with_no_escapes() {
    for typed in [
        r"Rename snake_case_name in C:\Users\Rocky\notes.md",
        "a <div> and a | pipe and [1]",
        "**Bold**, *slanted*, `code` and ~~gone~~",
        "First line\nSecond line",
    ] {
        assert_eq!(round(typed), typed);
    }
}

#[test]
fn what_the_app_puts_in_keeps_its_spaces_and_its_formatting() {
    let schema = as_typed().schema().clone();
    let back = |text: &str| {
        let blocks = blocks_of(&schema, text).unwrap();
        let doc = schema.node("doc", None, blocks, Vec::new()).unwrap();
        markdown_of(&doc)
    };
    assert_eq!(back("/review "), "/review ");
    assert_eq!(back("Read @src/moon.rs "), "Read @src/moon.rs ");
    assert_eq!(back("Two lines\nhere"), "Two lines\nhere");
    assert_eq!(back("**Bold** then\n- a list"), "**Bold** then\n\n- a list");
}

struct Knows(&'static [(&'static str, Option<&'static str>)]);

impl crate::ui::Mentions for Knows {
    fn computers(&self) -> Vec<SharedString> {
        vec!["The studio PC".into()]
    }

    fn named(&self, id: &str, on: Option<&str>) -> Option<crate::ui::Named> {
        let known = self.0.iter().any(|(known, there)| *known == id && *there == on);
        known.then(|| crate::ui::Named {
            title: "Stable project sort order".into(),
            folders: Vec::new(),
            state: icebow_proto::SessionState::Done,
            on: None,
        })
    }

    fn open(&self, _: &str, _: Option<&str>) {}

    fn opens_files(&self) -> bool {
        false
    }

    fn open_file(&self, _: &str) {}
}

/// `text` put in the Line, as its chips (`session w12`, `file src/moon.rs`) and words, and as it
/// is written back.
fn put_in(text: &str) -> (Vec<String>, String) {
    let schema = as_typed().schema().clone();
    let naming: Naming = Rc::new(Knows(&[("w12", None), ("w7", Some("The studio PC"))]));
    let blocks = chipped(&schema, &blocks_of(&schema, text).unwrap(), Some(&naming));
    let doc = schema.node("doc", None, blocks, Vec::new()).unwrap();
    let mut chips = Vec::new();
    doc.descendants(&mut |node, _, _, _| {
        let given = |key: &str| node.attrs().get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        match node.ty().name() {
            SESSION => chips.push(format!("session {}{}", given(ID), given(ON))),
            FILE => chips.push(format!("file {}", given(PATH))),
            _ => {}
        }
        true
    });
    (chips, markdown_of(&doc))
}

#[test]
fn what_names_a_session_or_a_file_is_a_chip_written_back_as_it_was() {
    let text = "Check w12 and [@moon.rs](src/moon.rs), then w7 on The studio PC";
    let (chips, written) = put_in(text);
    assert_eq!(chips, ["session w12", "file src/moon.rs", "session w7The studio PC"]);
    assert_eq!(written, text);
    let (chips, written) = put_in("Read [@my notes.md](<notes/my notes.md>) **like w12**");
    assert_eq!(chips, ["file notes/my notes.md", "session w12"]);
    assert_eq!(written, "Read [@my notes.md](<notes/my notes.md>) **like w12**");
}

#[test]
fn a_chip_just_picked_leaves_its_space_to_go_on_from() {
    assert_eq!(put_in("Check [@tides.csv](tides.csv) ").1, "Check [@tides.csv](tides.csv) ");
    assert_eq!(put_in("**Check** w12 ").1, "**Check** w12 ");
    assert_eq!(put_in("Check w12 ").1, "Check w12 ");
}

#[test]
fn an_unknown_id_code_and_a_link_to_a_page_stay_words() {
    for text in ["w9 is gone", "Merged `icebow/w12` and `w12`", "See [@docs](https://example.com)", "icebow/w12"] {
        let (chips, written) = put_in(text);
        assert!(chips.is_empty(), "{text}: {chips:?}");
        assert_eq!(written, text);
    }
}

#[test]
fn blocks_are_written_as_markdown() {
    assert_eq!(round("- one\n- two"), "- one\n- two");
    assert_eq!(round("1. one\n2. two"), "1. one\n2. two");
    assert_eq!(round("# Plan\n\nThen this"), "# Plan\n\nThen this");
    assert_eq!(round("```rust\nfn main() {}\n```"), "```rust\nfn main() {}\n```");
    assert_eq!(round("> quoted"), "> quoted");
}

fn editor_with(text: &str) -> EditorSession {
    let schema = as_typed().schema().clone();
    let blocks = blocks_of(&schema, text).unwrap();
    let doc = schema.node("doc", None, blocks, Vec::new()).unwrap();
    let state = EditorState::create(EditorStateConfig::new(schema).doc(doc)).unwrap();
    EditorSession::new(state, NodeViews::new())
}

fn move_caret(session: &EditorSession, pos: usize) {
    let state = session.state();
    let mut tr = state.tr();
    let sel = TextSelection::create(tr.doc(), pos, None);
    tr.set_selection(sel);
    session.dispatch(tr).unwrap();
}

#[test]
fn an_at_before_the_caret_in_a_multiline_message_asks_for_a_mention() {
    let text = "Line one\nTake care of the issue in @\nBefore starting, cleanup stale worktrees";
    let session = editor_with(text);
    // Paragraph 1: pos 0..10 ("Line one" is 1..9), Paragraph 2: starts at 10, content at 11.
    // "Take care of the issue in @" is 27 UTF-16 units, so caret right after '@' is 11 + 27 = 38.
    move_caret(&session, 38);
    assert_eq!(asked_at(&session.state()), Some(MentionAt { from: 37, to: 38, asked: Asked::Mention(String::new()) }));

    // Moving the caret onto line 3 clears the mention query.
    move_caret(&session, 45);
    assert_eq!(asked_at(&session.state()), None);

    // Query with characters in the middle of a line.
    let mid = editor_with("Check @w2 and then continue");
    move_caret(&mid, 1 + 9); // right after "@w2"
    assert_eq!(asked_at(&mid.state()), Some(MentionAt { from: 1 + 6, to: 1 + 9, asked: Asked::Mention("w2".into()) }));

    // Email address does not trigger.
    let mail = editor_with("mail ada@example.com");
    move_caret(&mail, 1 + 9); // right after '@'
    assert_eq!(asked_at(&mail.state()), None);
}

#[test]
fn a_bare_session_id_being_typed_asks_for_sessions_only() {
    let at_end = |text: &str| {
        let session = editor_with(text);
        move_caret(&session, 1 + text.encode_utf16().count());
        asked_at(&session.state())
    };
    assert_eq!(at_end("w-"), Some(MentionAt { from: 1, to: 3, asked: Asked::Session("w-".into()) }));
    assert_eq!(at_end("ask w-4k9"), Some(MentionAt { from: 1 + 4, to: 1 + 9, asked: Asked::Session("w-4k9".into()) }));
    // Phones capitalise a sentence's first letter.
    assert_eq!(at_end("W-4k").map(|found| found.asked), Some(Asked::Session("W-4k".into())));
    assert_eq!(at_end("see (w-4").map(|found| found.asked), Some(Asked::Session("w-4".into())));
    // An `@` mention still wins.
    assert_eq!(at_end("@w-4k").map(|found| found.asked), Some(Asked::Mention("w-4k".into())));
    // Not inside a word, past six id characters, with letters ids never use, or without the dash.
    assert_eq!(at_end("new-w-"), None);
    assert_eq!(at_end("a/w-4k"), None);
    assert_eq!(at_end("w-4k9m2xy"), None);
    assert_eq!(at_end("w-ill"), None);
    assert_eq!(at_end("w"), None);
    assert_eq!(at_end("w-4k "), None);

    // Picking replaces what was typed with the chip.
    let session = editor_with("ask w-4k please");
    move_caret(&session, 1 + 8);
    assert!(insert_chip(&session, SESSION, &[(ID, "w-4k9m2x")]));
    assert_eq!(markdown_of(session.state().doc()), "ask w-4k9m2x please");
}

#[test]
fn inserting_a_chip_at_the_caret_keeps_following_lines_and_caret_position() {
    let text = "Line one\nTake care of the issue in @w\nBefore starting, cleanup stale worktrees";
    let session = editor_with(text);
    // Paragraph 2 content starts at 11; "Take care of the issue in @w" is 28 chars -> caret at 39.
    move_caret(&session, 39);
    assert!(insert_chip(&session, SESSION, &[(ID, "w12")]));
    let expected = "Line one\nTake care of the issue in w12 \nBefore starting, cleanup stale worktrees";
    assert_eq!(markdown_of(session.state().doc()), expected);
    // Caret sits right after the inserted chip (1) + space (1): 11 + 26 + 2 = 39.
    assert_eq!(session.state().selection().head(), 39);
    assert_eq!(asked_at(&session.state()), None);

    // When a space already follows the '@', no duplicate space is added.
    let mid = editor_with("Check @ and go");
    move_caret(&mid, 1 + 7); // right after '@'
    assert!(insert_chip(&mid, SESSION, &[(ID, "w12")]));
    assert_eq!(markdown_of(mid.state().doc()), "Check w12 and go");
    assert_eq!(mid.state().selection().head(), 1 + 6 + 2);
}

#[test]
fn pasting_a_copied_message_chips_known_sessions_and_preserves_selection() {
    let naming: Naming = Rc::new(Knows(&[("w12", None), ("w7", Some("The studio PC"))]));
    let session = editor_with("");
    let pasted = "https://github.com/longbridge/nsh/releases/tag/v0.8.0\nTake care of the issue in w12\nBefore starting, cleanup stale worktrees";
    assert!(session.paste_text(pasted));
    assert!(chip_doc(&session, Some(&naming)));
    let doc = session.state().doc().clone();
    let mut chips = Vec::new();
    doc.descendants(&mut |node, _, _, _| {
        if node.ty().name() == SESSION {
            chips.push(node.attrs().get(ID).and_then(Value::as_str).unwrap_or_default().to_owned());
        }
        true
    });
    assert_eq!(chips, ["w12"]);
    assert_eq!(markdown_of(&doc), pasted);
    assert_eq!(session.state().selection().head(), Selection::at_end(&doc).head());
}

#[test]
fn pasting_a_bare_cross_machine_session_qualifies_the_chip() {
    struct RemoteBare;
    impl crate::ui::Mentions for RemoteBare {
        fn computers(&self) -> Vec<SharedString> {
            vec!["ROCKYPC".into()]
        }
        fn named(&self, id: &str, on: Option<&str>) -> Option<crate::ui::Named> {
            (id == "w191" && on.is_none()).then(|| crate::ui::Named {
                title: "Debating Subagent Roles and Models".into(),
                folders: vec!["Icebow".into()],
                state: icebow_proto::SessionState::Running,
                on: Some("ROCKYPC".into()),
            })
        }
        fn open(&self, _: &str, _: Option<&str>) {}
        fn opens_files(&self) -> bool {
            false
        }
        fn open_file(&self, _: &str) {}
    }
    let naming: Naming = Rc::new(RemoteBare);
    let session = editor_with("");
    assert!(session.paste_text("Changed in w191 now"));
    assert!(chip_doc(&session, Some(&naming)));
    assert_eq!(markdown_of(session.state().doc()), "Changed in w191 on ROCKYPC now");
}

#[test]
fn typing_space_after_session_id_auto_chips_local_and_remote_references() {
    struct MixedNaming;
    impl crate::ui::Mentions for MixedNaming {
        fn computers(&self) -> Vec<SharedString> {
            vec!["ROCKYPC".into()]
        }
        fn named(&self, id: &str, on: Option<&str>) -> Option<crate::ui::Named> {
            match (id, on) {
                ("w1275", None) => Some(crate::ui::Named {
                    title: "Connecting Icebow And Rex Via Tailscale".into(),
                    folders: vec!["Icebow".into()],
                    state: icebow_proto::SessionState::Running,
                    on: None,
                }),
                ("w191", None) => Some(crate::ui::Named {
                    title: "Debating Subagent Roles and Models".into(),
                    folders: vec!["Icebow".into()],
                    state: icebow_proto::SessionState::Running,
                    on: Some("ROCKYPC".into()),
                }),
                ("w1", None) => Some(crate::ui::Named {
                    title: "First".into(),
                    folders: Vec::new(),
                    state: icebow_proto::SessionState::Done,
                    on: None,
                }),
                _ => None,
            }
        }
        fn open(&self, _: &str, _: Option<&str>) {}
        fn opens_files(&self) -> bool {
            false
        }
        fn open_file(&self, _: &str) {}
    }

    let naming: Naming = Rc::new(MixedNaming);
    let session_chips = |doc: &Node| -> Vec<(String, Option<String>)> {
        let mut out = Vec::new();
        doc.descendants(&mut |node, _, _, _| {
            if node.ty().name() == SESSION {
                let id = node.attrs().get(ID).and_then(Value::as_str).unwrap_or_default().to_owned();
                let on = node.attrs().get(ON).and_then(Value::as_str).map(str::to_owned);
                out.push((id, on));
            }
            true
        });
        out
    };

    // Typing a space right after `w1275` chips it and leaves the caret right after the space.
    let typed_space = Arc::new(AtomicBool::new(false));
    let schema = as_typed().schema().clone();
    let blocks = blocks_of(&schema, "Fix the wrong reference, tell w1275").unwrap();
    let doc = schema.node("doc", None, blocks, Vec::new()).unwrap();
    let state = EditorState::create(
        EditorStateConfig::new(schema.clone())
            .doc(doc)
            .plugins(vec![Arc::new(WatchTypedSpace { flag: typed_space.clone() })]),
    )
    .unwrap();
    let editor = EditorSession::new(state, NodeViews::new());
    let end = Selection::at_end(editor.state().doc()).head();
    move_caret(&editor, end);
    let mut tr = editor.state().tr();
    tr.insert_text(" ", Some(end), Some(end));
    editor.dispatch(tr).unwrap();
    assert!(typed_space.swap(false, Ordering::Relaxed));
    assert!(chip_before_space(&editor, Some(&naming)));
    assert_eq!(session_chips(editor.state().doc()), vec![("w1275".to_owned(), None)]);
    assert_eq!(markdown_of(editor.state().doc()), "Fix the wrong reference, tell w1275 ");
    assert_eq!(editor.state().selection().head(), Selection::at_end(editor.state().doc()).head());

    // Cross-machine `w191` followed by punctuation + space chips as `w191 on ROCKYPC` and keeps `, `.
    let editor = editor_with("Changed in w191, ");
    let end = Selection::at_end(editor.state().doc()).head();
    move_caret(&editor, end);
    assert!(chip_before_space(&editor, Some(&naming)));
    assert_eq!(session_chips(editor.state().doc()), vec![("w191".to_owned(), Some("ROCKYPC".to_owned()))]);
    assert_eq!(markdown_of(editor.state().doc()), "Changed in w191 on ROCKYPC, ");

    // Typing `@w1275 ` must NOT chip `w1275` leaving a stray `@`.
    let at_editor = editor_with("Check @w1275 ");
    move_caret(&at_editor, Selection::at_end(at_editor.state().doc()).head());
    assert!(!chip_before_space(&at_editor, Some(&naming)));
    assert!(session_chips(at_editor.state().doc()).is_empty());

    // Joined paths (`icebow/w1275 `) and unknown IDs (`w9999 `) stay plain text.
    for plain in ["Branch icebow/w1275 ", "Unknown w9999 "] {
        let e = editor_with(plain);
        move_caret(&e, Selection::at_end(e.state().doc()).head());
        assert!(!chip_before_space(&e, Some(&naming)), "{plain}");
        assert!(session_chips(e.state().doc()).is_empty());
    }

    // Reverting a 2-char `[w1] ` chip back to plain `w1 ` does NOT falsely trigger `WatchTypedSpace`.
    let flag = Arc::new(AtomicBool::new(false));
    let chip = atom(&schema, SESSION, &[(ID, "w1")], Vec::new()).unwrap();
    let para = schema
        .node(
            &MarkdownNames::default().paragraph,
            None,
            Fragment::from(vec![chip, schema.text(" ", Vec::new())]),
            Vec::new(),
        )
        .unwrap();
    let doc = schema.node("doc", None, Fragment::from(vec![para]), Vec::new()).unwrap();
    let state = EditorState::create(
        EditorStateConfig::new(schema.clone()).doc(doc).plugins(vec![Arc::new(WatchTypedSpace { flag: flag.clone() })]),
    )
    .unwrap();
    let undo_editor = EditorSession::new(state, NodeViews::new());
    move_caret(&undo_editor, Selection::at_end(undo_editor.state().doc()).head());
    let mut undo_tr = undo_editor.state().tr();
    undo_tr.replace_with(1, 2, Fragment::from(vec![schema.text("w1", Vec::new())])).unwrap();
    undo_editor.dispatch(undo_tr).unwrap();
    assert!(!flag.load(Ordering::Relaxed));
}
