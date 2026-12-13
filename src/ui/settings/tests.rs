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
