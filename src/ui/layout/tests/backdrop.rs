//! The picture chosen, behind the pages of a stack.

use super::*;

#[test]
fn a_picture_reaches_behind_the_systems_bar_and_leaves_the_page_below_it() -> Result<(), String> {
    use nsh_core::{
        ApproxTextEngine, Core, MountItem,
        element::{Environment, Root},
        platform::Os,
    };
    use nsh_engine::EngineConfig;
    use nsh_testing::Headless;

    use crate::prefs::{Backdrop, Prefs};

    fn folder() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("mf-page-backdrop-{}", std::process::id()))
    }

    fn page() -> impl IntoElement {
        crate::ui::tokens::take_the_systems_colours();
        let held = view().flex_1().test_id("held");
        let page = stacked_over_picture("pane", Some(PageBar::new(|| "Icebow".into())), || {}, held);
        let size = window();
        view().w(px(size.width.0)).h(px(size.height.0)).child(stack(page, None::<View>))
    }

    #[component]
    fn Plain() -> impl IntoElement {
        page()
    }

    #[component]
    fn Pictured() -> impl IntoElement {
        let prefs = Prefs::start_with(folder(), true);
        prefs.set_backdrop(Some(Backdrop::kept(&folder(), &folder().join("tide.png")).unwrap()));
        page()
    }

    std::fs::create_dir_all(folder()).map_err(|e| e.to_string())?;
    std::fs::write(folder().join("tide.png"), nsh_core::image::rgba_png(1, 1, &[1, 2, 3, 255]))
        .map_err(|e| e.to_string())?;

    let size = Size::new(Points(874.0), Points(834.0));
    let bar = |root: Root| {
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(Environment { os: Os::Ios, ..Default::default() });
        core.mount_root(&root);
        let batch = core.commit().expect("commit layout");
        let of_the_page = batch.items.iter().rev().find_map(|item| match item {
            MountItem::ScreenConfig { config, .. } => Some(config.background_color),
            _ => None,
        });
        // None is the system's own colour, which would hide the picture.
        of_the_page.flatten().expect("the bar has a colour of Icebow's").0 & 0xff
    };
    assert_eq!(bar(Root::of::<Plain>()), 0xff, "with no picture the bar is the page's colour");
    assert!(bar(Root::of::<Pictured>()) <= 2, "over a picture the bar hides nothing of it");

    let shown = |root: Root| -> Result<Headless, String> {
        let mut config = EngineConfig::new(root);
        config.environment.os = Os::Ios;
        config.viewport = size;
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:held")?;
        Ok(app)
    };
    let bounds = |app: &Headless, id: &str| -> Result<Bounds<Points>, String> {
        Ok(app.screen().layout(id)?.ok_or_else(|| format!("no {id}"))?.bounds)
    };
    let before = bounds(&shown(Root::of::<Plain>())?, "id:held")?;
    let mut app = shown(Root::of::<Pictured>())?;
    app.wait_for("id:page-backdrop")?;
    let (held, picture) = (bounds(&app, "id:held")?, bounds(&app, "id:page-backdrop")?);
    let _ = std::fs::remove_dir_all(folder());

    assert!(before.origin.y.0 > 0.0, "the page starts below the bar: {before:?}");
    assert_eq!(held, before, "and stays there over a picture");
    assert_eq!(picture, Bounds { origin: Point::new(Points(0.0), Points(0.0)), size }, "which fills the whole page");
    Ok(())
}
