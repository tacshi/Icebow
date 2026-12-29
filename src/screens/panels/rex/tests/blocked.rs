//! The banner of a pane whose program waits for the person: what it asks, and only what answers it.

use std::{
    ops::{Deref, DerefMut},
    rc::Rc,
    sync::{Mutex, MutexGuard, PoisonError},
};

use icebow_client::Update;
use icebow_proto::{PasswordAsk, RexPaneSnapshot};
use nsh_core::{
    geometry::Points,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use super::super::{
    Open, RexTarget, main_view,
    prompt::{
        BlockedBannerState, BlockedMode, BlockedPromptStabilizer, DialogAnswer, PromptAction, classify_blocked_prompt,
    },
    view::{AttentionCallbacks, DialogCallbacks, blocked_attention_banner},
};
use crate::{desk::Desk, screens::looking::PasswordAnswer};

type Outcome = Result<(), Box<dyn std::error::Error>>;

const MOLE: &str = "Clean Your Mac\n\n➤ System caches need sudo. Enter continue, Space skip:";

/// What each named key does, and what it sends.
fn keys(line: &str) -> Option<Vec<(String, String)>> {
    let BlockedMode::PressKey { options, .. } = classify_blocked_prompt(Some("question"), None, Some(line)) else {
        return None;
    };
    let sent = |action| match action {
        PromptAction::Raw(bytes) => bytes,
        PromptAction::TuiSelect { .. } => panic!("a named key moves no selection"),
    };
    Some(options.into_iter().map(|option| (option.label, sent(option.action))).collect())
}

fn does(all: &[(&str, &str)]) -> Option<Vec<(String, String)>> {
    Some(all.iter().map(|(label, bytes)| ((*label).to_owned(), (*bytes).to_owned())).collect())
}

#[test]
fn keys_the_program_names_become_buttons() {
    assert_eq!(keys(MOLE), does(&[("Continue", "\r"), ("Skip", " ")]));
    assert_eq!(keys("Press Enter to continue or q to quit"), does(&[("Continue", "\r"), ("Quit", "q")]));
    assert_eq!(
        keys("Press RETURN/ENTER to continue or any other key to abort:"),
        does(&[("Continue", "\r"), ("Abort", "\x1b")])
    );
    assert_eq!(keys("Press any key to continue..."), does(&[("Continue", " ")]));
    assert_eq!(
        keys("Delete 3 files? Enter delete, s skip, [a] all, Ctrl+C quit"),
        does(&[("Delete", "\r"), ("Skip", "s"), ("All", "a")])
    );
}

#[test]
fn prose_and_text_prompts_name_no_keys() {
    for line in [
        "Enter password",
        "Enter password:",
        "Enter a value: ",
        "Enter the branch name, or a tag:",
        "Enter name, or q to quit:",
        "Enter password, Esc cancel:",
        "Which branch should I use, main or develop?",
        "What is your name?",
        "Proceed? [y/N]",
    ] {
        assert_eq!(keys(line), None, "{line}");
    }
}

#[test]
fn a_menu_with_a_footer_of_keys_stays_a_menu() {
    let menu = "Proceed?\n❯ 1. Yes\n  2. No\nEnter to confirm · Esc to cancel\n";
    let mode = classify_blocked_prompt(Some("permission"), None, Some(menu));
    assert!(matches!(mode, BlockedMode::VerifiedChoices { .. }), "{mode:?}");
}

#[test]
fn the_banner_asks_what_the_program_asks() {
    let pane = ("studio".to_owned(), "sess:1".to_owned(), "block:1".to_owned());
    let mut stabilizer = BlockedPromptStabilizer::default();
    let asked = stabilizer.resolve(&pane, Some("question"), None, Some(MOLE), None).unwrap();
    assert_eq!(asked.caption, "System caches need sudo");

    // A cleared screen mid-resize keeps the keys; the next question does not.
    assert_eq!(stabilizer.resolve(&pane, Some("question"), None, Some("\n"), None), Some(asked));
    let next = stabilizer.resolve(&pane, Some("question"), None, Some("What is your name?"), None).unwrap();
    assert_eq!(next.mode, BlockedMode::OpenReply);

    let asked = stabilizer.resolve(&pane, Some("permission"), None, Some("Remove 4 worktrees? [y/N] "), None).unwrap();
    assert_eq!(asked.caption, "Permission \u{00b7} Remove 4 worktrees?");
}

fn ask() -> PasswordAsk {
    PasswordAsk { window: 7, says: "sudo is trying to execute a command as administrator.".into() }
}

#[test]
fn a_dialog_speaks_for_itself_and_is_a_prompt_of_its_own() {
    let behind = state("Password needed", BlockedMode::Auth);
    let here = behind.clone().with_dialog("Studio", Some(ask()));
    assert_eq!(here.caption, "sudo is trying to execute a command as administrator.");
    assert_eq!(here.about.as_deref(), Some("Studio is waiting for Touch ID or its password"));
    assert_ne!(here.sig, behind.sig, "putting the prompt away must not put its dialog away");

    let locked = behind.clone().with_dialog("Studio", None);
    assert_eq!(locked.caption, "Studio is asking for its password");
    assert_eq!(locked.mode, BlockedMode::Dialog(DialogAnswer::OnItsScreen));
}

fn state(caption: &str, mode: BlockedMode) -> BlockedBannerState {
    BlockedBannerState { sig: "sig".into(), caption: caption.into(), about: None, mode }
}

/// The banner to show, and what its buttons did: the view runs on a thread of its own.
static SHOWN: Mutex<Option<(f32, BlockedBannerState, bool)>> = Mutex::new(None);
static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Held by the one banner shown at a time.
static ALONE: Mutex<()> = Mutex::new(());

fn hear(what: impl Into<String>) {
    HEARD.lock().unwrap().push(what.into());
}

fn heard() -> Vec<String> {
    std::mem::take(&mut HEARD.lock().unwrap())
}

struct Banner {
    app: Headless,
    _alone: MutexGuard<'static, ()>,
}

impl Deref for Banner {
    type Target = Headless;

    fn deref(&self) -> &Headless {
        &self.app
    }
}

impl DerefMut for Banner {
    fn deref_mut(&mut self) -> &mut Headless {
        &mut self.app
    }
}

#[component]
fn Bench() -> impl IntoElement {
    let (width, state, kept) = SHOWN.lock().unwrap().take().expect("a banner to show");
    let callbacks = AttentionCallbacks {
        on_write_raw: Rc::new(|bytes| hear(bytes)),
        on_send_reply: Rc::new(|text| {
            hear(format!("reply {text}"));
            true
        }),
        on_select_choice: Rc::new(|action| hear(format!("{action:?}"))),
        on_focus_terminal: Rc::new(|| hear("terminal")),
        on_dismiss: Rc::new(|| hear("dismiss")),
        dialog: DialogCallbacks {
            on_view_screen: Rc::new(|| hear("screen")),
            password_for: Rc::new(move |_| {
                let by_hand = Rc::new(|password| hear(format!("typed {password}")));
                PasswordAnswer::for_test(kept, Rc::new(|| hear("face")), by_hand)
            }),
            on_cancel: Rc::new(|ask| hear(format!("cancel {}", ask.window))),
        },
    };
    view().w(px(width)).child(blocked_attention_banner(state, callbacks))
}

/// The banner of `state` alone, `width` wide on a phone or an iPad; `kept` is whether the device
/// keeps the computer's password.
fn shown(width: f32, state: BlockedBannerState, kept: bool) -> Result<Banner, String> {
    let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    *SHOWN.lock().unwrap() = Some((width, state, kept));
    heard();
    let mut config = EngineConfig::new(Root::of::<Bench>());
    config.environment.os = Os::Ios;
    config.environment.idiom = if width < 600.0 { Idiom::Phone } else { Idiom::Pad };
    config.viewport = nsh_core::Size::new(Points(width), Points(400.0));
    let mut app = Headless::start(config).map_err(|why| why.to_string())?;
    app.wait_for("id:rex-attention-prompt").map_err(|why| why.to_string())?;
    Ok(Banner { app, _alone: alone })
}

fn has(app: &Headless, id: &str) -> bool {
    app.screen().layout(&format!("id:{id}")).ok().flatten().is_some()
}

/// The left, top, right and bottom of what `id` names.
fn edges(app: &Headless, id: &str) -> Result<[f32; 4], String> {
    let found = app.screen().layout(&format!("id:{id}")).map_err(|why| why.to_string())?;
    let at = found.ok_or_else(|| format!("no {id}"))?.bounds;
    let (left, top) = (at.origin.x.0, at.origin.y.0);
    Ok([left, top, left + at.size.width.0, top + at.size.height.0])
}

/// Every one of `ids` is inside a banner `width` wide, and none covers another.
fn fits(app: &Headless, width: f32, ids: &[&str]) -> Outcome {
    let all = ids.iter().map(|id| edges(app, id)).collect::<Result<Vec<_>, _>>()?;
    for (at, (id, [left, top, right, bottom])) in ids.iter().zip(&all).enumerate() {
        assert!(*left >= -0.5 && *right <= width + 0.5, "{id} leaves a banner {width} wide: {left}..{right}");
        for (other, [l, t, r, b]) in ids.iter().zip(&all).take(at) {
            let apart = *right <= l + 0.5 || r - 0.5 <= *left || *bottom <= t + 0.5 || b - 0.5 <= *top;
            assert!(apart, "{id} covers {other}");
        }
    }
    Ok(())
}

#[test]
fn a_program_that_waits_for_a_key_gets_its_keys_and_no_reply_line() -> Outcome {
    let mode = classify_blocked_prompt(Some("question"), None, Some(MOLE));
    let ids = ["rex-attention-prompt", "rex-choice-0", "rex-choice-1", "rex-quick-ctrl-c", "rex-attention-dismiss"];
    for width in [320.0, 390.0, 820.0] {
        let mut app = shown(width, state("System caches need sudo", mode.clone()), false)?;
        fits(&app, width, &ids)?;
        assert!(!has(&app, "rex-reply-input") && !has(&app, "rex-reply-toggle"));
        app.press("id:rex-choice-1")?;
        app.press("id:rex-quick-ctrl-c")?;
        assert_eq!(heard(), ["Raw(\" \")", "\u{0003}"]);
    }
    Ok(())
}

#[test]
fn a_question_is_answered_beside_it_on_a_wide_screen_and_under_it_on_a_phone() -> Outcome {
    let mode = classify_blocked_prompt(Some("question"), None, Some(MOLE));
    let wide = shown(820.0, state("System caches need sudo", mode.clone()), false)?;
    let ([_, _, _, asked], [_, top, ..]) = (edges(&wide, "rex-attention-prompt")?, edges(&wide, "rex-choice-0")?);
    assert!(top < asked, "the answers must stand beside the question on an iPad");
    let [_, _, _, bottom] = edges(&wide, "rex-attention-banner")?;
    assert!(bottom <= 64.0, "one row on an iPad, not {bottom} points");
    drop(wide);

    let narrow = shown(320.0, state("System caches need sudo", mode), false)?;
    let ([_, _, _, asked], [_, top, ..]) = (edges(&narrow, "rex-attention-prompt")?, edges(&narrow, "rex-choice-0")?);
    assert!(top >= asked, "the answers must stand under the question on a phone");
    Ok(())
}

#[test]
fn an_open_question_gets_a_reply_line() -> Outcome {
    let mut app = shown(320.0, state("Waiting for reply", BlockedMode::OpenReply), false)?;
    app.wait_for("id:rex-reply-input")?;
    fits(&app, 320.0, &["rex-attention-prompt", "rex-reply-input", "rex-reply-send", "rex-attention-dismiss"])?;
    let ([_, _, _, bottom], [_, line, ..]) = (edges(&app, "rex-quick-esc")?, edges(&app, "rex-reply-input")?);
    assert!(bottom <= line, "Esc must stand above the reply line");
    let ([_, top, _, bottom], [_, up, _, down]) = (edges(&app, "rex-reply-input")?, edges(&app, "rex-reply-send")?);
    assert!((top - up).abs() <= 0.5 && (bottom - down).abs() <= 0.5, "the line and Send must be of one height");
    let ([_, top, _, bottom], [_, up, _, down]) =
        (edges(&app, "rex-attention-prompt")?, edges(&app, "rex-attention-dismiss")?);
    assert!((top + bottom - up - down).abs() <= 4.0, "a question of one line must be level with its close button");
    app.type_text("id:rex-reply-input", "Start with 1 and 2")?;
    app.press("id:rex-reply-send")?;
    app.press("id:rex-quick-esc")?;
    app.press("id:rex-quick-ctrl-c")?;
    app.press("id:rex-attention-dismiss")?;
    assert_eq!(heard(), ["reply Start with 1 and 2", "\x1b", "\u{0003}", "dismiss"]);
    Ok(())
}

#[test]
fn choices_can_be_swapped_for_a_reply_line_and_back() -> Outcome {
    let screen = "Do you want to proceed?\n❯ 1. Allow once\n  2. Allow for session\n  3. Deny\n";
    let mode = classify_blocked_prompt(Some("permission"), Some("Run cargo test?"), Some(screen));
    let mut app = shown(360.0, state("Permission \u{00b7} Run cargo test?", mode), false)?;
    fits(&app, 360.0, &["rex-choice-0", "rex-choice-1", "rex-choice-2", "rex-reply-toggle", "rex-quick-esc"])?;
    app.press("id:rex-choice-1")?;
    assert_eq!(heard(), ["TuiSelect { delta: 1 }"]);
    app.press("id:rex-reply-toggle")?;
    app.wait_for("id:rex-reply-input")?;
    assert!(!has(&app, "rex-choice-0"));
    app.press("id:rex-reply-toggle")?;
    app.wait_for("id:rex-choice-0")?;
    Ok(())
}

#[test]
fn a_password_is_typed_in_the_terminal_only() -> Outcome {
    let mut app = shown(320.0, state("Password needed", BlockedMode::Auth), false)?;
    fits(&app, 320.0, &["rex-attention-prompt", "rex-auth-focus", "rex-quick-ctrl-c", "rex-attention-dismiss"])?;
    assert!(!has(&app, "rex-reply-input"), "a password must never go on a plain line");
    app.press("id:rex-auth-focus")?;
    app.press("id:rex-quick-ctrl-c")?;
    assert_eq!(heard(), ["terminal", "\u{0003}"]);
    Ok(())
}

#[test]
fn a_dialog_is_answered_with_face_id_where_the_password_is_kept() -> Outcome {
    let dialog = state("", BlockedMode::Auth).with_dialog("Studio", Some(ask()));
    let ids = ["rex-attention-prompt", "password-answer", "rex-dialog-screen", "rex-dialog-cancel"];
    for width in [320.0, 820.0] {
        let mut app = shown(width, dialog.clone(), true)?;
        app.wait_for("text:Use Face ID")?;
        fits(&app, width, &ids)?;
        assert!(!has(&app, "rex-quick-ctrl-c"), "Control C does not reach a program behind its dialog");
        app.press("id:password-answer")?;
        app.press("id:rex-dialog-screen")?;
        app.press("id:rex-dialog-cancel")?;
        assert_eq!(heard(), ["face", "screen", "cancel 7"]);
    }
    Ok(())
}

#[test]
fn a_dialog_takes_a_typed_password_where_none_is_kept() -> Outcome {
    let dialog = state("", BlockedMode::Auth).with_dialog("Studio", Some(ask()));
    for width in [320.0, 820.0] {
        let mut app = shown(width, dialog.clone(), false)?;
        app.wait_for("text:Enter password")?;
        app.press("id:password-answer")?;
        app.wait_for("id:password-line")?;
        assert!(!has(&app, "rex-dialog-cancel"), "the line leaves room for nothing else");
        fits(&app, width, &["rex-attention-prompt", "password-line", "rex-attention-dismiss"])?;
        app.press("id:password-back")?;
        app.wait_for("id:rex-dialog-cancel")?;
        assert!(heard().is_empty());
    }
    Ok(())
}

#[test]
fn a_dialog_on_a_locked_computer_is_answered_on_its_screen() -> Outcome {
    let mut app = shown(320.0, state("", BlockedMode::Auth).with_dialog("Studio", None), true)?;
    assert!(!has(&app, "password-answer") && !has(&app, "rex-quick-ctrl-c"));
    app.press("id:rex-dialog-screen")?;
    assert_eq!(heard(), ["screen"]);
    Ok(())
}

#[test]
fn a_pane_that_waits_for_a_password_shows_the_dialog_on_its_computer() -> Outcome {
    #[component]
    fn PaneBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-dialog-{}", std::process::id()));
        let homes = ["here", "studio"].map(|name| root.join(name));
        for home in &homes {
            let _ = std::fs::create_dir_all(home);
        }
        let desk = Desk::test_with_homes(&homes);
        let host = untracked(|| desk.hosts())[1];
        host.hear_for_test(Update::Host("Studio".into()));
        let mut list = super::sample_snapshot();
        list.hosts[0].is_local = true;
        host.rex_list().set(Some(list));
        let target = RexTarget {
            host_id: "studio".into(),
            host_label: "Studio".into(),
            session_id: "sess:1".into(),
            session_label: "main".into(),
            block_id: "block:blocked".into(),
            block_label: "claude".into(),
        };
        let pane = RexPaneSnapshot {
            host_id: "studio".into(),
            session_id: "sess:1".into(),
            block_id: "block:blocked".into(),
            program_state: Some("blocked".into()),
            program_kind: Some("auth".into()),
            output: "System cleanup requires admin access, Touch ID or password\n".into(),
            ..RexPaneSnapshot::default()
        };
        host.rex_cache().update(|cache| {
            cache.panes.insert(target.key(), pane);
        });
        let open = Open::new();
        open.pick(desk, host, target);
        cleanup(move || {
            for host in untracked(|| desk.hosts()) {
                host.end();
            }
            let _ = std::fs::remove_dir_all(&root);
        });
        let asks = move |password: Option<PasswordAsk>| {
            host.hear_for_test(Update::Asking { asking: password.is_some(), at_computer: false, password });
        };
        view()
            .flex_1()
            .child(nsh_base::button().test_id("ask").on_press(move || asks(Some(ask()))).child(text("Ask")))
            .child(nsh_base::button().test_id("answered").on_press(move || asks(None)).child(text("Answered")))
            .child(main_view(desk, open))
    }

    let mut config = EngineConfig::new(Root::of::<PaneBench>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Pad;
    config.viewport = nsh_core::Size::new(Points(1180.0), Points(820.0));
    let mut app = Headless::start(config).map_err(|why| why.to_string())?;
    app.wait_for("id:rex-auth-focus")?;
    app.press("id:ask")?;
    app.wait_for("id:password-answer")?;
    assert!(!has(&app, "rex-auth-focus"), "typing in the terminal answers no dialog");
    // No host hears this one, so the dialog stays, and with it the way to answer it.
    app.press("id:rex-dialog-cancel")?;
    app.wait_for("id:rex-dialog-cancel")?;
    app.press("id:rex-attention-dismiss")?;
    assert!(!has(&app, "rex-attention-banner"));
    app.press("id:answered")?;
    app.wait_for("id:rex-auth-focus")?;
    Ok(())
}
