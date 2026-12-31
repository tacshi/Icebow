use super::*;
use crate::ui::room;

#[test]
fn grouped_page_adds_safe_area_to_scroll_padding() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn SettingsBench() -> impl IntoElement {
        grouped_page(view().h(px(120.0)).test_id("settings-card"))
    }

    let mut config = EngineConfig::new(Root::of::<SettingsBench>());
    config.environment.os = nsh_core::platform::Os::Ios;
    config.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
    config.environment.safe_area =
        nsh_core::Edges { top: Points(59.0), right: Points(12.0), bottom: Points(34.0), left: Points(12.0) };
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:settings-card")?;
    let card = app.screen().layout("id:settings-card")?.ok_or_else(|| "settings-card not laid out".to_owned())?.bounds;
    let expected_side = room::INSET + 12.0;
    assert!(
        (card.origin.x.0 - expected_side).abs() <= 0.5,
        "settings content must clear left safe area + inset: {:?}",
        card
    );
    assert!(
        ((card.origin.x.0 + card.size.width.0) - (390.0 - expected_side)).abs() <= 0.5,
        "settings content must clear right safe area + inset: {:?}",
        card
    );
    Ok(())
}

#[test]
fn masked_secret_input_matches_save_button_height_across_platforms() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::fields::{MaskedFieldCopy, masked_secret_field};

    #[component]
    fn SecretFieldBench() -> impl IntoElement {
        let body = || {
            view().w_full().p_4().child(masked_secret_field(
                || SharedString::from("Face ID unlock password"),
                || false,
                || false,
                MaskedFieldCopy {
                    saved_note: "Password saved for Face ID unlock.",
                    show_dot: false,
                    change_label: "Change",
                    clear_label: "Forget",
                    placeholder: "Computer password for Face ID unlock",
                    password_autofill: true,
                    trim_input: false,
                },
                |_| {},
                || {},
            ))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    for (os, width, expected_h) in
        [(Os::Ios, 390.0, 40.0), (Os::Android, 412.0, 40.0), (Os::MacOs, 800.0, 34.0), (Os::MacOs, 420.0, 40.0)]
    {
        let mut config = EngineConfig::new(Root::of::<SecretFieldBench>());
        config.environment.os = os;
        config.viewport = nsh_core::Size::new(Points(width), Points(640.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("label:Face ID unlock password")?;
        let input = app
            .screen()
            .layout("label:Face ID unlock password")?
            .ok_or_else(|| format!("{os:?} input missing"))?
            .bounds;
        let save = app.screen().layout("role:button")?.ok_or_else(|| format!("{os:?} Save button missing"))?.bounds;
        assert!(
            (input.size.height.0 - expected_h).abs() <= 0.5,
            "{os:?} ({width}pt) input height should be {expected_h}, got {:?}",
            input
        );
        assert!(
            (input.size.height.0 - save.size.height.0).abs() <= 0.5,
            "{os:?} ({width}pt) input height ({}) must match Save button height ({})",
            input.size.height.0,
            save.size.height.0
        );
        assert!(
            (input.origin.y.0 - save.origin.y.0).abs() <= 0.5,
            "{os:?} ({width}pt) input top ({}) must align with Save button top ({})",
            input.origin.y.0,
            save.origin.y.0
        );
    }
    Ok(())
}

#[test]
fn segmented_compact_keeps_short_labels_wider_than_tall_across_platforms() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::choices::{SegmentedStyle, segmented};

    #[component]
    fn CompactSegmentedBench() -> impl IntoElement {
        let chosen = signal("all");
        let body = move || {
            view().w_full().p_4().items_center().child(view().test_id("compact-bar").child(segmented(
                "Palette scope",
                SegmentedStyle::Compact,
                vec![("all", None, "All"), ("repos", None, "Repos"), ("commands", None, "Commands")],
                move || chosen.get(),
                move |next| chosen.set(next),
            )))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    #[component]
    fn StandardSegmentedBench() -> impl IntoElement {
        let body = || {
            view().w_full().p_4().items_center().child(view().test_id("standard-bar").child(segmented(
                "Item state",
                SegmentedStyle::Standard,
                vec![("open", None, "Open"), ("all", None, "All")],
                || "open",
                |_| {},
            )))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    for (os, width, expected_compact_h, expected_bar_h, min_touch) in [
        (Os::Ios, 390.0, 28.0, 32.0, Some(44.0)),
        (Os::Android, 412.0, 28.0, 32.0, Some(48.0)),
        (Os::MacOs, 800.0, 24.0, 28.0, None),
    ] {
        let mut config = EngineConfig::new(Root::of::<CompactSegmentedBench>());
        config.environment.os = os;
        config.viewport = nsh_core::Size::new(Points(width), Points(640.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:compact-bar")?;
        let bar = app.screen().layout("id:compact-bar")?.ok_or_else(|| format!("{os:?} compact-bar missing"))?.bounds;
        assert!(
            (bar.size.height.0 - expected_bar_h).abs() <= 0.5,
            "{os:?} compact bar height should be {expected_bar_h}, got {:?}",
            bar
        );
        let all_tab =
            app.screen().layout("role:tab[All]")?.ok_or_else(|| format!("{os:?} compact All tab missing"))?.bounds;
        assert!(
            (all_tab.size.height.0 - expected_compact_h).abs() <= 0.5,
            "{os:?} compact All tab height should be {expected_compact_h}, got {:?}",
            all_tab
        );
        assert!(
            all_tab.size.width.0 > all_tab.size.height.0,
            "{os:?} compact All tab must be wider than tall: {:?}",
            all_tab
        );

        let mut std_config = EngineConfig::new(Root::of::<StandardSegmentedBench>());
        std_config.environment.os = os;
        std_config.viewport = nsh_core::Size::new(Points(width), Points(640.0));
        let mut std_app = Headless::start(std_config).map_err(|e| e.to_string())?;
        std_app.wait_for("id:standard-bar")?;
        let standard_all =
            std_app.screen().layout("role:tab[All]")?.ok_or_else(|| format!("{os:?} standard All tab missing"))?.bounds;
        assert!(
            standard_all.size.width.0 > standard_all.size.height.0,
            "{os:?} standard All tab must be wider than tall: {:?}",
            standard_all
        );
        if let Some(target) = min_touch {
            assert!(
                all_tab.size.width.0 >= target,
                "{os:?} compact All tab width must meet touch target {target}: {:?}",
                all_tab
            );
            assert!(
                standard_all.size.width.0 >= target,
                "{os:?} standard All tab width must meet touch target {target}: {:?}",
                standard_all
            );
        }
    }
    Ok(())
}

#[test]
fn secret_edit_drawer_stays_collapsed_until_edit_and_round_trips_save_forget() -> Result<(), String> {
    use std::sync::{Mutex, OnceLock};

    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::{
        fields::{SecretDrawerCopy, secret_edit_drawer},
        rows::{listed, row_button, row_toggle_button},
    };
    use crate::ui::Icon;

    static SAVED_PASSWORDS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    static FORGOT_COUNT: OnceLock<Mutex<usize>> = OnceLock::new();
    SAVED_PASSWORDS.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap().clear();
    *FORGOT_COUNT.get_or_init(|| Mutex::new(0)).lock().unwrap() = 0;

    #[component]
    fn ComputerUnlockBench() -> impl IntoElement {
        let open = signal(false);
        let kept = signal(false);
        let subtitle = move || {
            SharedString::from(if kept.get() {
                "Here now \u{00b7} Tailscale \u{00b7} Face ID"
            } else {
                "Here now \u{00b7} Tailscale"
            })
        };
        let edit =
            row_toggle_button(move || SharedString::from(if open.get() { "Done" } else { "Edit" }), move || open.get())
                .on_press(move || open.update(|v| *v = !*v));
        let remove = row_button("Remove", true);
        let end = view().flex_row().items_center().gap_1p5().child(edit).child(remove);
        let drawer = secret_edit_drawer(
            || SharedString::from("Face ID unlock password"),
            open,
            move || kept.get(),
            || false,
            SecretDrawerCopy {
                title: "Face ID unlock password",
                saved_hint: "Saved in Keychain",
                unset_hint: "Optional",
                placeholder_unset: "Enter computer password",
                placeholder_saved: "Enter new computer password",
                clear_label: "Forget",
                password_autofill: true,
                trim_input: false,
            },
            move |password| {
                SAVED_PASSWORDS.get().unwrap().lock().unwrap().push(password);
                kept.set(true);
            },
            move || {
                *FORGOT_COUNT.get().unwrap().lock().unwrap() += 1;
                kept.set(false);
            },
        );
        view()
            .w_full()
            .p_4()
            .test_id("computer-block")
            .child(listed(Icon::Computer, "RockyMac", subtitle, || true, end))
            .child(drawer)
    }

    let mut config = EngineConfig::new(Root::of::<ComputerUnlockBench>());
    config.environment.os = Os::Ios;
    config.viewport = nsh_core::Size::new(Points(390.0), Points(640.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("RockyMac")?;

    // Collapsed at rest: Edit is present, no password input or Save button is rendered.
    assert!(app.screen().layout("role:button[Edit]")?.is_some(), "Edit button should be visible at rest");
    assert!(
        app.screen().layout("label:Face ID unlock password")?.is_none(),
        "password input must be hidden until Edit is pressed"
    );
    assert!(app.screen().layout("role:button[Save]")?.is_none(), "Save button must be hidden until Edit is pressed");
    let collapsed_h = app
        .screen()
        .layout("id:computer-block")?
        .ok_or_else(|| "computer-block missing".to_owned())?
        .bounds
        .size
        .height
        .0;

    // Open drawer via Edit.
    app.press("role:button[Edit]")?;
    app.wait_for("label:Face ID unlock password")?;
    app.wait_for("role:button[Done]")?;
    app.wait_for("text:Optional")?;
    assert!(app.screen().layout("role:button[Forget]")?.is_none(), "Forget must stay hidden when no password is saved");
    let expanded_h = app
        .screen()
        .layout("id:computer-block")?
        .ok_or_else(|| "computer-block missing".to_owned())?
        .bounds
        .size
        .height
        .0;
    assert!(
        expanded_h > collapsed_h + 60.0,
        "drawer should expand below the compact row: {collapsed_h} -> {expanded_h}"
    );

    // Cancel discards draft and collapses back to the exact resting height.
    app.type_text("label:Face ID unlock password", "draft-discarded")?;
    app.press("role:button[Cancel]")?;
    app.wait_for("role:button[Edit]")?;
    assert!(app.screen().layout("label:Face ID unlock password")?.is_none());
    let after_cancel_h = app
        .screen()
        .layout("id:computer-block")?
        .ok_or_else(|| "computer-block missing".to_owned())?
        .bounds
        .size
        .height
        .0;
    assert!((after_cancel_h - collapsed_h).abs() <= 0.5, "collapsing must reclaim all drawer height");
    assert!(SAVED_PASSWORDS.get().unwrap().lock().unwrap().is_empty());

    // Reopen, save a password, and verify it collapses + updates subtitle.
    app.press("role:button[Edit]")?;
    app.wait_for("label:Face ID unlock password")?;
    app.type_text("label:Face ID unlock password", "s3cr3t")?;
    app.press("role:button[Save]")?;
    app.wait_for("role:button[Edit]")?;
    app.wait_for("text:/Face ID/")?;
    assert!(app.screen().layout("label:Face ID unlock password")?.is_none());
    assert_eq!(*SAVED_PASSWORDS.get().unwrap().lock().unwrap(), vec!["s3cr3t".to_owned()]);

    // Reopen while saved: Forget is visible and clears the password.
    app.press("role:button[Edit]")?;
    app.wait_for("text:Saved in Keychain")?;
    app.wait_for("role:button[Forget]")?;
    app.press("role:button[Forget]")?;
    app.wait_for("role:button[Edit]")?;
    assert!(app.screen().layout("label:Face ID unlock password")?.is_none());
    assert_eq!(*FORGOT_COUNT.get().unwrap().lock().unwrap(), 1);

    Ok(())
}

#[test]
fn text_edit_drawer_and_plugin_secret_stay_collapsed_until_edit_and_round_trip() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::{
        fields::{TextDrawerCopy, text_edit_drawer},
        rows::{StatusPillTone, card_status_header, listed, row_button, row_toggle_button},
    };
    use crate::ui::{Icon, plugin_secret_field};

    #[component]
    fn SettingsPolishBench() -> impl IntoElement {
        let open_ssh = signal(false);
        let ssh_host = signal(String::new());
        let secret_set = signal(false);
        let body = move || {
            let subtitle = move || {
                let s = ssh_host.get();
                if s.is_empty() {
                    SharedString::from("Here now \u{00b7} Tailscale")
                } else {
                    SharedString::from(format!("Here now \u{00b7} Tailscale \u{00b7} ssh: {s}"))
                }
            };
            let edit = row_toggle_button(
                move || SharedString::from(if open_ssh.get() { "Done" } else { "Edit" }),
                move || open_ssh.get(),
            )
            .test_id("ssh-edit-btn")
            .on_press(move || open_ssh.update(|v| *v = !*v));
            let ssh_drawer = text_edit_drawer(
                || SharedString::from("SSH host"),
                open_ssh,
                move || SharedString::from(ssh_host.get()),
                TextDrawerCopy {
                    title: "SSH host",
                    saved_hint: "Saved",
                    unset_hint: "Optional",
                    placeholder: "mac-studio or user@studio.local",
                    clear_label: "Clear",
                    plain: true,
                },
                move |next| ssh_host.set(next),
            );
            let secret = plugin_secret_field(
                || SharedString::from("API token"),
                move || secret_set.get(),
                move |_| secret_set.set(true),
                move || secret_set.set(false),
            );
            let header = card_status_header(
                "Proxy mode",
                "Direct (none configured).",
                || Some((StatusPillTone::Muted, SharedString::from("Direct"))),
                row_button("Edit", false).test_id("proxy-header-edit"),
            );
            view()
                .w_full()
                .p_4()
                .gap_3()
                .child(view().test_id("proxy-header").child(header))
                .child(
                    view()
                        .child(listed(
                            Icon::Computer,
                            "Studio",
                            subtitle,
                            || true,
                            view().flex_row().items_center().gap_1p5().child(edit).child(row_button("Remove", true)),
                        ))
                        .child(ssh_drawer),
                )
                .child(secret)
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    let mut cfg = EngineConfig::new(Root::of::<SettingsPolishBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.reduce_motion = true;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(720.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("Studio")?;

    // Header keeps Edit trailing on the top band (not stacked below).
    let hdr = app.screen().layout("id:proxy-header")?.ok_or("missing proxy-header")?.bounds;
    let hdr_edit = app.screen().layout("id:proxy-header-edit")?.ok_or("missing proxy-header-edit")?.bounds;
    assert!(
        hdr_edit.origin.x.0 > hdr.origin.x.0 + hdr.size.width.0 * 0.5,
        "header Edit button must sit on trailing side: {hdr_edit:?} in {hdr:?}"
    );

    // Neither SSH host input nor plugin secret input is rendered at rest.
    assert!(app.screen().layout("label:SSH host")?.is_none());
    assert!(app.screen().layout("label:API token")?.is_none());
    app.wait_for("text:Not set")?;

    // Desktop SSH host drawer round-trips save and clear.
    app.press("id:ssh-edit-btn")?;
    app.wait_for("label:SSH host")?;
    app.type_text("label:SSH host", "studio.local")?;
    app.press("role:button[Save]")?;
    app.wait_for("text:/ssh: studio\\.local/")?;
    assert!(app.screen().layout("label:SSH host")?.is_none());
    app.press("id:ssh-edit-btn")?;
    app.wait_for("role:button[Clear]")?;
    app.press("role:button[Clear]")?;
    app.wait_for("id:ssh-edit-btn")?;
    assert!(app.screen().layout("label:SSH host")?.is_none());

    // Plugin secret field round-trips Set -> Save -> Edit -> Clear.
    app.press("label:Set API token")?;
    app.wait_for("label:API token")?;
    app.type_text("label:API token", "tok_live_123")?;
    app.press("role:button[Save]")?;
    app.wait_for("text:/^Saved$/")?;
    assert!(app.screen().layout("label:API token")?.is_none());
    app.press("label:Edit API token")?;
    app.wait_for("role:button[Clear]")?;
    app.press("role:button[Clear]")?;
    app.wait_for("text:Not set")?;
    assert!(app.screen().layout("label:API token")?.is_none());

    Ok(())
}

#[test]
fn settings_search_ignores_raw_translation_keys() {
    let network = Part {
        key: "network",
        name: "settings.nav.network",
        glyph: crate::ui::Icon::Globe,
        under: Some("settings.group.system"),
        holds: "relay tailscale proxy rex",
    };
    assert!(!network.found("set"), "must not match raw key prefix 'settings'");
    assert!(!network.found("nav"), "must not match raw key segment 'nav'");
    assert!(network.found("network"), "must match localized display name");
    assert!(network.found("proxy"), "must match holds keywords");
}

#[test]
fn custom_instructions_preview_shares_action_row_with_save_and_toggles_preview_box() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::{
        fields::kept_words_with,
        rows::{preview_box, soft_toggle_button},
    };
    use crate::ui::Icon;

    #[component]
    fn InstructionsBench() -> impl IntoElement {
        let saved = signal(SharedString::from("Respect format tools"));
        let draft = signal(None::<String>);
        let preview = signal(false);
        let body = move || {
            let toggle = soft_toggle_button(
                move || if preview.get() { Icon::EyeOff } else { Icon::Eye },
                move || SharedString::from(if preview.get() { "Hide preview" } else { "Preview" }),
                move || preview.get(),
            )
            .test_id("preview-toggle")
            .on_press(move || preview.update(|open| *open = !*open));
            let editor = kept_words_with(
                draft,
                SharedString::from("Your own words"),
                move || saved.get(),
                SharedString::default,
                "Add instructions".to_owned(),
                move |next| saved.set(SharedString::from(next)),
                toggle,
            );
            view()
                .w_full()
                .p_4()
                .gap_2()
                .child(editor)
                .child(when(move || preview.get(), move || preview_box(move || saved.get()).test_id("preview-box")))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    for (os, width) in [(Os::Ios, 390.0), (Os::MacOs, 640.0)] {
        let mut cfg = EngineConfig::new(Root::of::<InstructionsBench>());
        cfg.environment.os = os;
        cfg.viewport = nsh_core::Size::new(Points(width), Points(640.0));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:preview-toggle")?;

        let field = app.screen().layout("label:Your own words")?.ok_or("missing field")?.bounds;
        let toggle = app.screen().layout("id:preview-toggle")?.ok_or("missing preview-toggle")?.bounds;
        let save = app.screen().layout("role:button[Save]")?.ok_or("missing Save")?.bounds;

        assert!(
            (toggle.origin.y.0 - save.origin.y.0).abs() <= 0.5,
            "{os:?}: preview toggle ({toggle:?}) and Save ({save:?}) must share one row"
        );
        assert!(
            (toggle.origin.x.0 - field.origin.x.0).abs() <= 0.5,
            "{os:?}: preview toggle ({toggle:?}) must align with field leading edge ({field:?})"
        );
        assert!(
            ((save.origin.x.0 + save.size.width.0) - (field.origin.x.0 + field.size.width.0)).abs() <= 0.5,
            "{os:?}: Save ({save:?}) must align with field trailing edge ({field:?})"
        );
        assert!(
            toggle.size.width.0 < field.size.width.0 * 0.7,
            "{os:?}: preview toggle must not stretch full width ({toggle:?} vs {field:?})"
        );

        assert!(app.screen().layout("id:preview-box")?.is_none());
        app.press("id:preview-toggle")?;
        app.wait_for("id:preview-box")?;
        app.press("id:preview-toggle")?;
        assert!(app.screen().layout("id:preview-box")?.is_none());
    }
    Ok(())
}

#[test]
fn agent_split_caps_height_keeps_detail_at_top_and_handles_empty_state() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{AgentRow, agent_split};

    fn make_row(idx: usize) -> AgentRow {
        AgentRow {
            key: SharedString::from(format!("agent-{idx}")),
            glyph: Icon::Claude,
            name: SharedString::from(format!("Agent {idx}")),
            version: SharedString::default(),
            says: SharedString::from("Ready"),
            usual: idx == 0,
            disabled: false,
            toggleable: true,
            act: SharedString::default(),
            quota: None,
            model: SharedString::default(),
        }
    }

    #[component]
    fn SplitBench() -> impl IntoElement {
        let count = signal(15usize);
        let picked = signal(SharedString::from("agent-14"));
        let added = signal(0usize);
        let rows = move || (0..count.get()).map(make_row).collect::<Vec<_>>();
        let body = move || {
            view()
                .w_full()
                .p_4()
                .gap_2()
                .child(nsh_base::button().test_id("clear-agents").on_press(move || count.set(0)).child(text("Clear")))
                .child(text(move || SharedString::from(format!("added:{}", added.get()))).test_id("added-count"))
                .child(agent_split(
                    rows,
                    picked,
                    move || added.update(|n| *n += 1),
                    |_| {},
                    |_, _| {},
                    move |key| view().h(px(240.0)).test_id("detail-inner").child(text(key)),
                ))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(body)
    }

    let mut cfg = EngineConfig::new(Root::of::<SplitBench>().translations(crate::i18n::translations()));
    cfg.environment.os = Os::MacOs;
    cfg.viewport = nsh_core::Size::new(Points(820.0), Points(760.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:agents-split")?;
    app.wait_for("id:agents-detail-header")?;

    let split = app.screen().layout("id:agents-split")?.ok_or("missing agents-split")?.bounds;
    let rail = app.screen().layout("id:agents-rail")?.ok_or("missing agents-rail")?.bounds;
    let detail_head = app.screen().layout("id:agents-detail-header")?.ok_or("missing agents-detail-header")?.bounds;

    assert!(
        split.size.height.0 <= 521.0,
        "15-agent split card must stay bounded at <= 520pt so detail stays visible: {split:?}"
    );
    assert!(
        (detail_head.origin.y.0 - split.origin.y.0).abs() <= 2.0,
        "detail header ({detail_head:?}) must stay pinned to the top of the split card ({split:?})"
    );
    assert!(
        rail.size.height.0 <= split.size.height.0,
        "rail ({rail:?}) must stay inside the bounded split card ({split:?})"
    );

    app.press("id:agents-add")?;
    app.wait_for("text:added:1")?;

    app.press("id:clear-agents")?;
    app.wait_for("id:agents-empty")?;
    app.press("id:agents-empty-add")?;
    app.wait_for("text:added:2")?;
    Ok(())
}

#[test]
fn segments_with_too_little_room_wrap_within_their_track() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::choices::{segment_tab, segment_track};

    #[component]
    fn NarrowTrack() -> impl IntoElement {
        let tabs = ["To do", "In progress", "In review", "Done"]
            .map(|name| segment_tab(|| false, 28.0).test_id(name).child(label(name, Type::Micro).number_of_lines(1)));
        let track = segment_track("Task status", 28.0).test_id("track").children(tabs);
        view().w(px(200.0)).flex_row().flex_wrap().child(track)
    }

    let mut config = EngineConfig::new(Root::of::<NarrowTrack>());
    config.environment.os = Os::Ios;
    config.viewport = nsh_core::Size::new(Points(390.0), Points(400.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:track")?;
    let track = app.screen().layout("id:track")?.ok_or("no track")?.bounds;
    assert!(track.size.width.0 <= 200.0, "the track stays in its room: {track:?}");
    let top = |name: &str| -> Result<f32, String> {
        Ok(app.screen().layout(&format!("id:{name}"))?.ok_or("no tab")?.bounds.origin.y.0)
    };
    assert!(top("Done")? > top("To do")?, "the last goes on a line under the first");
    // Each is pressed over 44pt, half of what it lacks above it and half below.
    assert!(top("Done")? - top("To do")? >= 44.0, "and is pressed clear of it");
    for name in ["To do", "In progress", "In review", "Done"] {
        let tab = app.screen().layout(&format!("id:{name}"))?.ok_or("no tab")?.bounds;
        let (right, bottom) = (tab.origin.x.0 + tab.size.width.0, tab.origin.y.0 + tab.size.height.0);
        assert!(right <= track.origin.x.0 + track.size.width.0, "{name} is within it: {tab:?} in {track:?}");
        assert!(bottom <= track.origin.y.0 + track.size.height.0, "and under its foot: {tab:?} in {track:?}");
    }
    Ok(())
}

#[test]
fn swatches_start_where_their_heading_does_at_every_text_size() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::choices::swatches;

    const MARK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><path d="M0 0h8v8z"/></svg>"##;

    #[component]
    fn Colors() -> impl IntoElement {
        let icons =
            ["Icebow", "Graphite", "Lavender", "Mint"].map(|name| (name, SharedString::from(name), MARK.to_owned()));
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let grid = swatches("Colors", icons.to_vec(), || "Icebow", |_| {});
            view().w(px(300.0)).child(card(view().child(label("Heading", Type::Body)).child(grid)))
        })
    }

    for text_size in [1.0, 1.25, 1.35, 2.0] {
        let mut config = EngineConfig::new(Root::of::<Colors>());
        config.environment.os = nsh_core::platform::Os::MacOs;
        config.environment.font_scale = text_size;
        config.viewport = nsh_core::Size::new(Points(300.0), Points(900.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("text:Heading")?;
        let left = |what: &str| -> Result<f32, String> {
            Ok(app.screen().layout(what)?.ok_or_else(|| format!("no {what}"))?.bounds.origin.x.0)
        };
        let heading = left("text:Heading")?;
        // All of a swatch, whose focus ring is drawn outside it, is as far from the card's edge.
        let swatch = left("role:button[Icebow, chosen]").or_else(|_| left("role:button[/Icebow/]"))?;
        assert!((swatch - heading).abs() < 0.5, "{text_size}: swatch at {swatch}, heading at {heading}");
        for name in ["Icebow", "Graphite", "Lavender", "Mint"] {
            let words = left(&format!("text:{name}"))?;
            assert!(words >= heading - 0.5, "{text_size}: {name} at {words}, heading at {heading}");
        }
    }
    Ok(())
}

#[test]
fn a_swatch_widens_for_a_word_its_column_is_too_narrow_for() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::choices::swatches;

    const MARK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><path d="M0 0h8v8z"/></svg>"##;
    const LONG: &str = "Extraordinarily";

    #[component]
    fn Colors() -> impl IntoElement {
        let icons =
            ["Mint", LONG, "High contrast", "Nord"].map(|name| (name, SharedString::from(name), MARK.to_owned()));
        nsh_core::element::desktop::window()
            .id("main")
            .open(true)
            .content(move || view().w(px(600.0)).child(swatches("Colors", icons.to_vec(), || "Mint", |_| {})))
    }

    let mut config = EngineConfig::new(Root::of::<Colors>());
    config.environment.os = nsh_core::platform::Os::MacOs;
    config.viewport = nsh_core::Size::new(Points(600.0), Points(400.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("text:Mint")?;
    let bounds = |what: &str| -> Result<_, String> {
        Ok(app.screen().layout(what)?.ok_or_else(|| format!("no {what}"))?.bounds)
    };
    let (short, long, two) = (bounds("text:Mint")?, bounds(&format!("text:{LONG}"))?, bounds("text:High contrast")?);
    assert_eq!(long.size.height, short.size.height, "the word is on one line");
    assert!(two.size.height > short.size.height, "and two words are still on two");
    let button = |name: &str| bounds(&format!("role:button[{name}]"));
    let column = button("Nord")?.size.width;
    assert_eq!(button("High contrast")?.size.width, column, "names that fit keep one width");
    assert!(button(LONG)?.size.width > column, "only the long word's swatch is wider");
    Ok(())
}

#[test]
fn the_tab_of_the_settings_page_shown_stays_in_view_as_a_window_opens_and_narrows() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::keybindings::{Keybindings, KeybindingsConfig, NavZone, focus_scope};

    const NAMES: [&str; 8] =
        ["General", "Appearance", "Shortcuts", "Agents", "Instructions", "Permissions", "Projects", "About"];

    #[component]
    fn Opened() -> impl IntoElement {
        let parts =
            || NAMES.map(|name| Part { key: name, name, glyph: Icon::Settings, under: None, holds: "" }).to_vec();
        let host = || HostStatus { name: "Mac".into(), detail: "Running".into(), online: true };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            provide_context(Keybindings::in_memory(KeybindingsConfig::default()));
            // As the app shows it, its tabs reached by the arrow keys too.
            focus_scope(
                NavZone::Session,
                || true,
                true,
                None,
                move || {
                    let (card, backdrop, page) = (motion(), motion(), text("The page"));
                    settings_frame(parts, || "About", |_| {}, || {}, host, || {}, &card, &backdrop, || true, page)
                },
            )
        })
    }

    let mut config = EngineConfig::new(Root::of::<Opened>());
    config.environment.os = nsh_core::platform::Os::MacOs;
    config.viewport = nsh_core::Size::new(Points(1200.0), Points(700.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("role:tab[About]")?;
    for width in [1200.0, 700.0, 500.0, 320.0] {
        app.set_viewport(nsh_core::Size::new(Points(width), Points(700.0)))?;
        app.wait_for("role:tab[About]")?;
        let tab = app.screen().layout("role:tab[About]")?.ok_or("no tab")?.bounds;
        let (left, right) = (tab.origin.x.0, tab.origin.x.0 + tab.size.width.0);
        assert!(left >= 0.0 && right <= width, "in view {width} wide: {left}..{right}");
    }
    let glides = app.screen().commands().iter().rev().find_map(|(_, command)| match command {
        nsh_core::Command::ScrollTo { animated, .. } => Some(*animated),
        _ => None,
    });
    assert_eq!(glides, Some(false), "it is there at once, not sliding under the eye");
    Ok(())
}

/// What a computer can do is known only once it is connected, which may be after Settings is opened.
#[test]
fn a_part_that_comes_while_settings_is_open_is_listed_too() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::keybindings::{Keybindings, KeybindingsConfig, NavZone, focus_scope};

    #[component]
    fn Opened() -> impl IntoElement {
        let connected = signal(false);
        let parts = move || {
            let part = |name| Part { key: name, name, glyph: Icon::Settings, under: None, holds: "" };
            let mut parts = vec![part("General")];
            parts.extend(connected.get().then(|| part("Plugins")));
            parts
        };
        let host = || HostStatus { name: "Mac".into(), detail: "Running".into(), online: true };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            provide_context(Keybindings::in_memory(KeybindingsConfig::default()));
            focus_scope(
                NavZone::Session,
                || true,
                true,
                None,
                move || {
                    let (card, backdrop) = (motion(), motion());
                    let connect = nsh_base::button().test_id("connect").on_press(move || connected.set(true));
                    let page = view()
                        .child(connect.child(text("Connect")))
                        .child(view().test_id("phone").child(settings_list(parts, false, || None, |_| {})));
                    settings_frame(parts, || "General", |_| {}, || {}, host, || {}, &card, &backdrop, || true, page)
                },
            )
        })
    }

    for width in [1200.0, 500.0] {
        let mut config = EngineConfig::new(Root::of::<Opened>());
        config.environment.os = nsh_core::platform::Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(width), Points(700.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("role:tab[General]")?;
        assert!(app.screen().layout("role:tab[Plugins]")?.is_none(), "{width} wide: not there yet");
        app.press("id:connect")?;
        app.wait_for("role:tab[Plugins]")?;
        app.wait_for("id:phone >> text:/^Plugins$/")?;
    }
    Ok(())
}

#[test]
fn the_chevron_of_a_picker_held_wider_than_its_name_is_at_its_end() {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{Pick, PickStyle, pick};

    #[component]
    fn PickBench() -> impl IntoElement {
        let named = |test_id: &'static str, name: &'static str| {
            view().min_w(px(160.0)).max_w(px(160.0)).test_id(test_id).child(pick(
                PickStyle::Standard,
                || "Project".into(),
                move || vec![Pick { key: "one".into(), name: name.into(), about: "".into() }],
                || "one".into(),
                || false,
                |_| {},
            ))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_row()
                .gap_2()
                .child(named("short", "nsh"))
                .child(named("long", "a-name-far-longer-than-its-room"))
        })
    }

    let mut config = EngineConfig::new(Root::of::<PickBench>());
    config.environment.os = nsh_core::platform::Os::MacOs;
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:nsh").unwrap();
    let right = |selector: &str| {
        let bounds = app.screen().layout(selector).unwrap().unwrap().bounds;
        bounds.origin.x.0 + bounds.size.width.0
    };
    // What is right of the name: the gap, the chevron, the padding and the border.
    let beside_long = right("id:long") - right("text:a-name-far-longer-than-its-room");
    let beside_short = right("id:short") - right("text:nsh");
    assert!(beside_long > 20.0, "the chevron keeps its room beside a long name: {beside_long}");
    assert!((beside_short - beside_long).abs() < 0.5, "short: {beside_short}, long: {beside_long}");
}
