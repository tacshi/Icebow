use super::*;

#[test]
fn a_reply_that_was_not_sent_goes_back_ahead_of_what_was_written_since() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let file = |name: &str| DraftAttachment::Local(PathBuf::from("desk").join(name));
    let reply = Reply::new();
    reply.attach([file("chart.png"), file("chart.png")]);
    let said = reply.take("Look at the chart".into());
    assert_eq!((said.draft.as_str(), said.attached.len()), ("Look at the chart", 1));
    assert!(!reply.has_attached());

    reply.draft().set("And the notes".into());
    reply.attach([file("notes.txt")]);
    reply.put_back(said);
    assert_eq!(reply.draft().get_untracked(), "Look at the chart\n\nAnd the notes");
    assert_eq!(reply.attached.get_untracked(), [file("chart.png"), file("notes.txt")]);
}

#[test]
fn what_was_not_sent_goes_back_ahead_of_what_was_written_since_and_what_both_hold_is_kept_once() {
    let file = |name: &str| DraftAttachment::Local(PathBuf::from("desk").join(name));
    let chose = |value: &str| Chosen { id: "model".into(), value: value.into() };
    let said = Unsent {
        draft: "Read the tide notes".into(),
        quotes: vec![Quote::from("high water")],
        editing: Some(4),
        attached: vec![file("tide notes.txt"), file("chart.png")],
        preferred: vec![chose("large")],
    };
    assert_eq!(said.clone().before(Unsent::default()), said, "into an empty line, all of it as it was");
    let since = Unsent {
        draft: "And the chart".into(),
        quotes: vec![Quote { words: "high water".into(), reply: "At Whitby".into() }],
        attached: vec![file("chart.png"), file("survey.csv")],
        preferred: vec![chose("default")],
        ..Unsent::default()
    };
    let back = said.before(since);
    assert_eq!(back.draft, "Read the tide notes\n\nAnd the chart");
    assert_eq!(back.quotes, [Quote { words: "high water".into(), reply: "At Whitby".into() }]);
    assert_eq!(back.editing, Some(4));
    assert_eq!(back.attached, [file("tide notes.txt"), file("chart.png"), file("survey.csv")]);
    assert_eq!(back.preferred, [chose("default")]);
    let replied = Unsent { quotes: vec![Quote::from("low water")], ..Unsent::default() };
    let typed = Unsent { draft: "Later".into(), editing: Some(9), ..Unsent::default() };
    let back = replied.before(typed);
    assert_eq!((back.draft.as_str(), back.editing), ("Later", Some(9)));
}

#[test]
fn what_was_not_sent_goes_back_to_the_line_it_was_said_in_even_while_another_is_shown() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let drafts = Drafts::new();
    let new = (PathBuf::from("home"), None);
    let open = (PathBuf::from("home"), Some(SessionId("w1".into())));
    drafts.speak_to(new.clone());
    drafts.attach(vec![PathBuf::from("tide notes.txt")]);
    let said = drafts.take("Read the tide notes".into());
    assert_eq!(drafts.written(), Unsent::default(), "sending empties the line");
    assert!(drafts.put_back(&new, said.clone()));
    assert_eq!(drafts.written(), said);
    let said = drafts.take("Read the tide notes".into());
    drafts.draft.set("And the chart".into());
    drafts.speak_to(open);
    drafts.draft.set("Something else".into());
    assert!(!drafts.put_back(&new, said));
    assert_eq!(drafts.draft.get_untracked(), "Something else", "the line shown keeps what it holds");
    drafts.speak_to(new);
    let back = drafts.written();
    assert_eq!(back.draft, "Read the tide notes\n\nAnd the chart");
    assert_eq!(back.attached, [DraftAttachment::Local(PathBuf::from("tide notes.txt"))]);
}

#[test]
fn new_session_draft_follows_across_hosts_while_keeping_host_preferred_and_session_drafts_apart() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let drafts = Drafts::new();
    let pc_new = (PathBuf::from("pc"), None);
    let mac_new = (PathBuf::from("mac"), None);
    let pc_open = (PathBuf::from("pc"), Some(SessionId("w1".into())));

    drafts.speak_to(pc_new.clone());
    drafts.draft.set("Fix the bug".into());
    drafts.attach(vec![PathBuf::from("shot.png")]);
    drafts.prefer("model", "pc-model");

    // Switching to another computer on the new-session screen keeps text and attachments,
    // while swapping host-scoped model/agent preferences.
    drafts.speak_to(mac_new.clone());
    assert_eq!(drafts.draft.get_untracked(), "Fix the bug");
    assert_eq!(drafts.attached(), [DraftAttachment::Local(PathBuf::from("shot.png"))]);
    assert!(drafts.preferred().is_empty());

    drafts.draft.set("Fix the bug on Mac".into());
    drafts.prefer("model", "mac-model");

    drafts.speak_to(pc_new.clone());
    assert_eq!(drafts.draft.get_untracked(), "Fix the bug on Mac");
    assert_eq!(drafts.attached(), [DraftAttachment::Local(PathBuf::from("shot.png"))]);
    assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "pc-model".into() }]);

    // Existing sessions keep their own independent draft slot.
    drafts.speak_to(pc_open.clone());
    assert_eq!(drafts.written(), Unsent::default());
    drafts.draft.set("Session note".into());

    // Returning to new session on either host restores the shared new-session draft and that host's prefs.
    drafts.speak_to(mac_new.clone());
    assert_eq!(drafts.draft.get_untracked(), "Fix the bug on Mac");
    assert_eq!(drafts.attached(), [DraftAttachment::Local(PathBuf::from("shot.png"))]);
    assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "mac-model".into() }]);

    // A failed new-session send from pc restores text into the visible new-session line even if
    // the user switched to mac, while restoring pc's preferred options only to pc.
    drafts.speak_to(pc_new.clone());
    let failed = drafts.take("Fix the bug on Mac".into());
    drafts.speak_to(mac_new.clone());
    assert!(drafts.put_back(&pc_new, failed));
    assert_eq!(drafts.draft.get_untracked(), "Fix the bug on Mac");
    assert_eq!(drafts.attached(), [DraftAttachment::Local(PathBuf::from("shot.png"))]);
    assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "mac-model".into() }]);
    drafts.speak_to(pc_new);
    assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "pc-model".into() }]);

    // Session draft stayed intact throughout.
    drafts.speak_to(pc_open);
    assert_eq!(drafts.draft.get_untracked(), "Session note");
}

fn summary_with_draft(id: &str, draft: Option<icebow_proto::SessionDraft>) -> SessionSummary {
    SessionSummary {
        id: SessionId(id.into()),
        title: id.into(),
        asked: None,
        projects: Vec::new(),
        state: icebow_proto::SessionState::Done,
        says: String::new(),
        updated_ms: 0,
        settled: false,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: String::new(),
        agents: Vec::new(),
        since_ms: 0,
        turns: 1,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        moving: None,
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        team: None,
        pinned: false,
        context_usage: None,
        draft,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
    }
}

#[test]
fn a_draft_follows_its_session_to_another_computer_unless_a_later_one_came_along() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let (mac, pc) = (PathBuf::from("/mac"), PathBuf::from("/pc"));
    let id = SessionId("w1".into());
    let told = |text: &str, rev| {
        let draft = icebow_proto::SessionDraft { text: text.into(), rev, updated_ms: 10, origin: "ios-2".into() };
        [summary_with_draft("w1", Some(draft))]
    };
    // What was known here, what was then written here, what came along, and what is to be there.
    for (known, written, came, wanted) in [
        (Some("ebb"), Some("ebb and flow"), Some(("ebb", 1)), "ebb and flow"),
        (Some("ebb"), Some(""), Some(("ebb", 1)), ""),
        (Some("ebb"), None, Some(("ebb, from the phone", 2)), "ebb, from the phone"),
        (None, None, Some(("ebb, from the phone", 1)), "ebb, from the phone"),
        (None, Some("flow"), None, "flow"),
    ] {
        let drafts = Drafts::new();
        drafts.speak_to((mac.clone(), Some(id.clone())));
        if let Some(known) = known {
            drafts.apply_remote(&mac, &told(known, 1));
        }
        if let Some(written) = written {
            drafts.draft().set(written.into());
            drafts.note_local_edit();
        }
        if let Some((came, rev)) = came {
            drafts.apply_remote(&pc, &told(came, rev));
        }
        drafts.goes_to(&id, &mac, &pc);
        assert_eq!(drafts.draft().get_untracked(), "", "nothing is left where it was");
        drafts.speak_to((pc.clone(), Some(id.clone())));
        assert_eq!(drafts.draft().get_untracked(), wanted);
        // The computer it went to is told of it when it has something else.
        let pushed = drafts.take_pending_push(&pc, &id).map(|(text, _)| text);
        assert_eq!(pushed.as_deref(), (came.map(|(came, _)| came) != Some(wanted)).then_some(wanted));
    }
}

#[test]
fn remote_draft_sync_applies_clears_ignores_echoes_and_protects_active_edits() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let drafts = Drafts::with_origin("mac-1");
    let home = PathBuf::from("home");
    let w1 = SessionId("w1".into());
    let w2 = SessionId("w2".into());

    drafts.speak_to((home.clone(), Some(w1.clone())));

    // Incoming remote draft updates the shown composer when clean.
    drafts.apply_remote(
        &home,
        &[
            summary_with_draft(
                "w1",
                Some(icebow_proto::SessionDraft {
                    text: "commit".into(),
                    rev: 1,
                    updated_ms: 10,
                    origin: "ios-2".into(),
                }),
            ),
            summary_with_draft(
                "w2",
                Some(icebow_proto::SessionDraft {
                    text: "background draft".into(),
                    rev: 1,
                    updated_ms: 10,
                    origin: "ios-2".into(),
                }),
            ),
        ],
    );
    assert_eq!(drafts.draft().get_untracked(), "commit");
    assert!(drafts.note_local_edit().is_none(), "remote-applied draft is not dirty");

    // Switching to w2 shows its synced background draft without marking either dirty.
    assert_eq!(drafts.speak_to((home.clone(), Some(w2.clone()))), None);
    assert_eq!(drafts.draft().get_untracked(), "background draft");
    assert!(drafts.note_local_edit().is_none());

    // Local edit marks w2 dirty; pushing & self-echo never clobber subsequent typing.
    drafts.draft().set("local edit".into());
    assert_eq!(drafts.note_local_edit(), Some((home.clone(), w2.clone())));
    let (text, origin) = drafts.take_pending_push(&home, &w2).expect("pending push");
    assert_eq!((text.as_str(), origin.as_str()), ("local edit", "mac-1"));
    drafts.mark_pushed(&home, &w2, &text);
    assert!(drafts.take_pending_push(&home, &w2).is_none());

    // User keeps typing before the echo arrives.
    drafts.draft().set("local edit more".into());
    assert_eq!(drafts.note_local_edit(), Some((home.clone(), w2.clone())));
    drafts.apply_remote(
        &home,
        &[
            summary_with_draft("w1", None),
            summary_with_draft(
                "w2",
                Some(icebow_proto::SessionDraft {
                    text: "local edit".into(),
                    rev: 2,
                    updated_ms: 20,
                    origin: "mac-1".into(),
                }),
            ),
        ],
    );
    assert_eq!(drafts.draft().get_untracked(), "local edit more", "self-echo must not clobber newer local text");

    // Switching away from a dirty session returns it for immediate flush.
    assert_eq!(drafts.speak_to((home.clone(), Some(w1.clone()))), Some((home.clone(), w2.clone())));
    assert_eq!(drafts.take_pending_push(&home, &w2), Some(("local edit more".into(), "mac-1".into())));

    // IME composing protects the shown editor from incoming remote overwrites.
    drafts.set_composing(true);
    drafts.apply_remote(
        &home,
        &[summary_with_draft(
            "w1",
            Some(icebow_proto::SessionDraft {
                text: "from phone while composing".into(),
                rev: 2,
                updated_ms: 30,
                origin: "ios-2".into(),
            }),
        )],
    );
    assert_eq!(drafts.draft().get_untracked(), "commit");
    drafts.set_composing(false);

    // Sending via take() clears dirty state so a pending debounce timer will not re-upload.
    drafts.draft().set("about to send".into());
    assert!(drafts.note_local_edit().is_some());
    let _ = drafts.take("about to send".into());
    assert!(drafts.take_pending_push(&home, &w1).is_none());

    // Host-side clear (origin == "") clears a clean remote draft.
    drafts.apply_remote(
        &home,
        &[summary_with_draft(
            "w1",
            Some(icebow_proto::SessionDraft {
                text: "from phone".into(),
                rev: 3,
                updated_ms: 40,
                origin: "ios-2".into(),
            }),
        )],
    );
    assert_eq!(drafts.draft().get_untracked(), "from phone");
    drafts.apply_remote(
        &home,
        &[summary_with_draft(
            "w1",
            Some(icebow_proto::SessionDraft { text: String::new(), rev: 4, updated_ms: 50, origin: String::new() }),
        )],
    );
    assert_eq!(drafts.draft().get_untracked(), "");

    // Rewind-editing does not push to shared draft, and cancel_edit restores synced text.
    drafts.apply_remote(
        &home,
        &[summary_with_draft(
            "w1",
            Some(icebow_proto::SessionDraft {
                text: "synced follow-up".into(),
                rev: 5,
                updated_ms: 60,
                origin: "ios-2".into(),
            }),
        )],
    );
    drafts.edit(2, "earlier turn words");
    assert!(drafts.note_local_edit().is_none());
    assert!(drafts.take_pending_push(&home, &w1).is_none());
    drafts.cancel_edit();
    assert_eq!(drafts.editing().get_untracked(), None);
    assert_eq!(drafts.draft().get_untracked(), "synced follow-up");

    // Oversized drafts are never pushed.
    drafts.draft().set("a".repeat(MAX_DRAFT_BYTES + 1));
    assert!(drafts.note_local_edit().is_none());
    assert!(drafts.take_pending_push(&home, &w1).is_none());
}

#[test]
fn clear_preferred_matching_drops_confirmed_options_without_clobbering_newer_choices() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let drafts = Drafts::new();
    let mac = PathBuf::from("mac");
    let pc = PathBuf::from("pc");
    let opt = |id: &str, chosen: &str| icebow_proto::AgentOption {
        id: id.into(),
        name: id.into(),
        about: String::new(),
        category: id.into(),
        choices: Vec::new(),
        current: String::new(),
        chosen: chosen.into(),
    };

    drafts.speak_to((mac.clone(), None));
    drafts.prefer("mode", "auto");
    drafts.prefer("model", "large");

    // An earlier in-flight reply for `accept-edits` must not wipe the newer `auto` choice.
    drafts.clear_preferred_matching(&mac, &[opt("mode", "accept-edits"), opt("model", "large")]);
    assert_eq!(drafts.preferred(), [Chosen { id: "mode".into(), value: "auto".into() }]);

    // Once the server confirms `auto`, the optimistic draft entry is cleared cleanly.
    drafts.clear_preferred_matching(&mac, &[opt("mode", "auto")]);
    assert!(drafts.preferred().is_empty());

    // Switching away keeps `preferred_aside` clean too when Settings updates or confirms it.
    drafts.prefer("mode", "plan");
    drafts.speak_to((pc.clone(), None));
    drafts.clear_preferred_option(&mac, "mode");
    drafts.speak_to((mac, None));
    assert!(drafts.preferred().is_empty());
}

#[test]
fn prefer_for_and_clear_preferred_keep_hosts_and_providers_isolated() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let drafts = Drafts::new();
    let mac = PathBuf::from("mac");
    let pc = PathBuf::from("pc");

    // Writing a preference for `pc` while `mac` is still shown never leaks onto `mac`.
    drafts.speak_to((mac.clone(), None));
    drafts.prefer_for(&pc, "model", "sonnet");
    assert!(drafts.preferred().is_empty());
    drafts.speak_to((pc.clone(), None));
    assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "sonnet".into() }]);

    // Switching back to `mac` keeps `mac` clean; clearing `pc` drops its aside overrides too.
    drafts.speak_to((mac.clone(), None));
    assert!(drafts.preferred().is_empty());
    drafts.clear_preferred_for(&pc);
    drafts.speak_to((pc, None));
    assert!(drafts.preferred().is_empty());

    // Incompatible overrides (e.g. Claude's `sonnet` after switching to Antigravity) are pruned
    // while valid pending overrides for the active provider stay intact.
    drafts.speak_to((mac.clone(), None));
    drafts.prefer_for(&mac, "model", "sonnet");
    drafts.prefer_for(&mac, "thought_level", "high");
    let agy_options = vec![
        icebow_proto::AgentOption {
            id: "model".into(),
            name: "Model".into(),
            about: String::new(),
            category: "model".into(),
            choices: vec![icebow_proto::OptionChoice {
                value: "gemini-pro".into(),
                name: "Gemini Pro".into(),
                about: String::new(),
            }],
            current: "gemini-pro".into(),
            chosen: String::new(),
        },
        icebow_proto::AgentOption {
            id: "thought_level".into(),
            name: "Thinking".into(),
            about: String::new(),
            category: "thought_level".into(),
            choices: vec![
                icebow_proto::OptionChoice { value: "low".into(), name: "Low".into(), about: String::new() },
                icebow_proto::OptionChoice { value: "high".into(), name: "High".into(), about: String::new() },
            ],
            current: "low".into(),
            chosen: String::new(),
        },
    ];
    drafts.clear_preferred_matching(&mac, &agy_options);
    assert_eq!(drafts.preferred(), [Chosen { id: "thought_level".into(), value: "high".into() }]);
}

#[test]
fn cancel_edit_restores_local_draft_and_quotes_and_composing_defers_remote_sync() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let drafts = Drafts::new();
    let home = PathBuf::from("mac");
    let w1 = SessionId("w1".into());
    drafts.speak_to((home.clone(), Some(w1.clone())));

    // Type unsent local draft + add a quote, enter rewind-edit, then cancel.
    drafts.draft().set("unsent local work".into());
    assert_eq!(drafts.note_local_edit(), Some((home.clone(), w1.clone())));
    let q = Quote { words: "selected line".into(), reply: "looks right".into() };
    drafts.quote(q.clone());
    drafts.edit(3, "earlier message");
    assert_eq!(drafts.draft().get_untracked(), "earlier message");
    assert!(drafts.quotes().get_untracked().is_empty());

    drafts.cancel_edit();
    assert_eq!(drafts.editing().get_untracked(), None);
    assert_eq!(drafts.draft().get_untracked(), "unsent local work");
    assert_eq!(drafts.quotes().get_untracked(), vec![q]);
    let (pushed, _) = drafts.take_pending_push(&home, &w1).expect("unsent pre-edit draft stays dirty");
    assert_eq!(pushed, "unsent local work");
    drafts.mark_pushed(&home, &w1, &pushed);

    // Remote draft update arriving mid-IME composition defers until composition ends.
    drafts.set_composing(true);
    drafts.apply_remote(
        &home,
        &[summary_with_draft(
            "w1",
            Some(icebow_proto::SessionDraft {
                text: "from ipad".into(),
                rev: 2,
                updated_ms: 99,
                origin: "ipad-1".into(),
            }),
        )],
    );
    assert_eq!(drafts.draft().get_untracked(), "unsent local work");
    drafts.set_composing(false);
    assert_eq!(drafts.draft().get_untracked(), "from ipad");
    assert!(drafts.take_pending_push(&home, &w1).is_none(), "remote sync must not mark local slot dirty");
}

#[test]
fn plugin_drafts_replace_or_append_offer_one_undo_preserve_typing_and_route_off_screen() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let drafts = Drafts::new();
    let home = PathBuf::from("mac");
    let w1 = (home.clone(), Some(SessionId("w1".into())));
    let w2 = (home.clone(), Some(SessionId("w2".into())));
    drafts.speak_to(w1.clone());

    // 1. Spell replaces the spell text and offers one Undo back to the spell.
    drafts.draft().set("/standup".into());
    let placed = drafts.receive_plugin_draft(
        &w1,
        "Yesterday: shipped actions\nToday: polish UI".into(),
        DraftPlace::Replace,
        "/standup".into(),
        "/standup",
    );
    assert!(placed);
    assert_eq!(drafts.draft().get_untracked(), "Yesterday: shipped actions\nToday: polish UI");
    assert!(drafts.undo().get_untracked().is_some());
    assert!(drafts.undo_plugin_draft());
    assert_eq!(drafts.draft().get_untracked(), "/standup");
    assert!(drafts.undo().get_untracked().is_none(), "only one Undo is offered");

    // 2. Action appends as a new paragraph when text already exists.
    drafts.draft().set("Check this:".into());
    let placed = drafts.receive_plugin_draft(
        &w1,
        "Explain this:\n\nlet x = 1;".into(),
        DraftPlace::Append,
        "Explain this".into(),
        "Check this:",
    );
    assert!(placed);
    assert_eq!(drafts.draft().get_untracked(), "Check this:\n\nExplain this:\n\nlet x = 1;");
    assert!(drafts.undo_plugin_draft());
    assert_eq!(drafts.draft().get_untracked(), "Check this:");

    // 3. Typing meanwhile does NOT overwrite; offers a tappable line instead.
    drafts.draft().set("I started typing something else".into());
    let placed =
        drafts.receive_plugin_draft(&w1, "Late draft".into(), DraftPlace::Append, "Explain this".into(), "Check this:");
    assert!(!placed);
    assert_eq!(drafts.draft().get_untracked(), "I started typing something else");
    assert_eq!(drafts.offered().get_untracked().as_ref().map(|o| o.text.as_str()), Some("Late draft"));
    assert!(drafts.accept_offered_draft());
    assert_eq!(drafts.draft().get_untracked(), "I started typing something else\n\nLate draft");
    assert!(drafts.offered().get_untracked().is_none());
    assert!(drafts.undo_plugin_draft());
    assert_eq!(drafts.draft().get_untracked(), "I started typing something else");

    // 4. Draft arriving after switching to another session goes to the originating session.
    drafts.speak_to(w2.clone());
    drafts.draft().set("Unrelated work in w2".into());
    let placed = drafts.receive_plugin_draft(
        &w1,
        "Returned for w1".into(),
        DraftPlace::Append,
        "Summarize".into(),
        "I started typing something else",
    );
    assert!(placed);
    assert_eq!(drafts.draft().get_untracked(), "Unrelated work in w2", "w2 stays untouched");
    drafts.speak_to(w1.clone());
    assert_eq!(drafts.draft().get_untracked(), "I started typing something else\n\nReturned for w1");
    assert!(drafts.undo().get_untracked().is_some(), "Undo followed the off-screen session");
}

#[test]
fn ime_deferred_remote_draft_does_not_mark_unchanged_local_draft_dirty() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let drafts = Drafts::new();
    let home = PathBuf::from("/tmp/ime-draft-host");
    let sid = SessionId("w-ime".into());
    drafts.speak_to((home.clone(), Some(sid.clone())));

    let mut s = summary_with_draft(
        "w-ime",
        Some(icebow_proto::SessionDraft {
            text: "initial".into(),
            origin: "other-device".into(),
            rev: 1,
            updated_ms: 1,
        }),
    );
    drafts.apply_remote(&home, &[s.clone()]);
    assert_eq!(drafts.draft().get_untracked(), "initial");

    drafts.set_composing(true);
    s.draft = Some(icebow_proto::SessionDraft {
        text: "from-phone".into(),
        origin: "other-device".into(),
        rev: 2,
        updated_ms: 2,
    });
    drafts.apply_remote(&home, &[s]);
    assert_eq!(drafts.draft().get_untracked(), "initial", "must defer while IME is active");

    assert!(drafts.note_local_edit().is_none(), "unchanged text must not be marked dirty during IME deferral");
    drafts.set_composing(false);
    assert_eq!(drafts.draft().get_untracked(), "from-phone", "deferred remote draft must apply once IME ends cleanly");
}

#[test]
fn forget_host_preserves_active_new_session_draft_across_next_speak_to() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let drafts = Drafts::new();
    let host_a = PathBuf::from("/tmp/host-a");
    let host_b = PathBuf::from("/tmp/host-b");
    drafts.speak_to((host_a.clone(), None));
    drafts.draft().set("my important new prompt".into());

    drafts.forget_host(&host_a);
    drafts.speak_to((host_b, None));
    assert_eq!(
        drafts.draft().get_untracked(),
        "my important new prompt",
        "forgetting the active host must not wipe the New Session draft on the next speak_to"
    );
}

#[test]
fn apply_remote_one_preserves_other_sessions_dirty_and_deferred_ime_state() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let drafts = Drafts::with_origin("mac-1");
    let home = PathBuf::from("/tmp/incremental-drafts");
    let sid_a = SessionId("w-a".into());
    let sid_b = SessionId("w-b".into());

    // Session A has an unsynced dirty draft waiting to flush.
    drafts.speak_to((home.clone(), Some(sid_a.clone())));
    drafts.draft().set("unsynced draft on A".into());
    assert_eq!(drafts.note_local_edit(), Some((home.clone(), sid_a.clone())));

    // Session B is currently open, synced at rev 1, and mid-IME composition with deferred rev 2.
    let _ = drafts.speak_to((home.clone(), Some(sid_b.clone())));
    let b_rev1 = summary_with_draft(
        "w-b",
        Some(icebow_proto::SessionDraft { text: "b-v1".into(), rev: 1, updated_ms: 1, origin: "ios".into() }),
    );
    drafts.apply_remote_one(&home, &b_rev1);
    assert_eq!(drafts.draft().get_untracked(), "b-v1");
    drafts.set_composing(true);
    let b_rev2 = summary_with_draft(
        "w-b",
        Some(icebow_proto::SessionDraft { text: "b-v2-deferred".into(), rev: 2, updated_ms: 2, origin: "ios".into() }),
    );
    drafts.apply_remote_one(&home, &b_rev2);
    assert_eq!(drafts.draft().get_untracked(), "b-v1");

    // An unrelated incremental update arrives for session C.
    let c_update = summary_with_draft(
        "w-c",
        Some(icebow_proto::SessionDraft { text: "c-v1".into(), rev: 1, updated_ms: 3, origin: "ios".into() }),
    );
    drafts.apply_remote_one(&home, &c_update);

    // Session A must STILL be marked dirty with its pending push intact!
    assert_eq!(drafts.dirty_sessions_for(&home), vec![sid_a.clone()]);
    assert_eq!(drafts.take_pending_push(&home, &sid_a), Some(("unsynced draft on A".into(), "mac-1".into())));

    // Session B's deferred IME update must STILL be intact and apply cleanly when IME ends!
    drafts.set_composing(false);
    assert_eq!(drafts.draft().get_untracked(), "b-v2-deferred");

    // Re-receiving B's rev 2 must STILL be ignored because B's seen_rev was not pruned!
    drafts.draft().set("b-v2-local".into());
    drafts.apply_remote_one(&home, &b_rev2);
    assert_eq!(drafts.draft().get_untracked(), "b-v2-local");
}
