use nsh_base::MenuButtonItem;

use super::choices::{Pick, pick_items};
use super::*;

#[test]
fn the_system_menu_of_a_setting_checks_the_one_chosen() {
    let one =
        |key: &str, name: &str| Pick { key: key.to_owned().into(), name: name.to_owned().into(), about: "".into() };
    let [choice] =
        <[MenuButtonItem; 1]>::try_from(pick_items(&[one("opus", "Opus"), one("sonnet", "Sonnet")], "sonnet")).unwrap();
    assert!(choice.inline && choice.single_selection);
    let checks: Vec<_> = choice.items.iter().map(|item| (item.id.to_string(), item.checked)).collect();
    assert_eq!(checks, [("opus".to_owned(), Some(false)), ("sonnet".to_owned(), Some(true))]);
}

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
