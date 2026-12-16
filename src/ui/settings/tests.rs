use super::*;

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
    let expected_side = tokens::inset() + 12.0;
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
