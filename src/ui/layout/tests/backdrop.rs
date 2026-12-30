//! The picture chosen, behind the pages of a stack.

use nsh_core::platform::{Idiom, Os, SizeClass};
use nsh_engine::{EngineConfig, Environment, Root};
use nsh_testing::Headless;

use super::{duo::Pose, *};
use crate::prefs::{Backdrop, Prefs};

/// The folder of the preferences of the test `name`.
fn folder(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("mf-backdrop-{name}-{}", std::process::id()))
}

/// A picture to choose in the folder of a test, which goes with this.
struct Tide(std::path::PathBuf);

impl Tide {
    fn of(name: &str) -> Result<Self, String> {
        let tide = Self(folder(name));
        let picture = nsh_core::image::rgba_png(1, 1, &[1, 2, 3, 255]);
        std::fs::create_dir_all(&tide.0).map_err(|e| e.to_string())?;
        std::fs::write(tide.0.join("tide.png"), picture).map_err(|e| e.to_string())?;
        Ok(tide)
    }
}

impl Drop for Tide {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Has the picture of the test `name` behind the app.
fn choose_tide(name: &str) {
    let folder = folder(name);
    let prefs = Prefs::start_with(folder.clone(), true);
    prefs.set_backdrop(Some(Backdrop::kept(&folder, &folder.join("tide.png")).unwrap()));
}

fn bounds(app: &Headless, id: &str) -> Result<Bounds<Points>, String> {
    Ok(app.screen().layout(id)?.ok_or_else(|| format!("no {id}"))?.bounds)
}

#[test]
fn a_picture_reaches_behind_the_systems_bar_and_leaves_the_page_below_it() -> Result<(), String> {
    use nsh_core::{ApproxTextEngine, Core, MountItem};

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
        choose_tide("page");
        page()
    }

    let _tide = Tide::of("page")?;
    let size = Size::new(Points(874.0), Points(834.0));
    let bar = |root: Root| {
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(nsh_core::element::Environment { os: Os::Ios, ..Default::default() });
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
    let before = bounds(&shown(Root::of::<Plain>())?, "id:held")?;
    let mut app = shown(Root::of::<Pictured>())?;
    app.wait_for("id:page-backdrop")?;
    let (held, picture) = (bounds(&app, "id:held")?, bounds(&app, "id:page-backdrop")?);

    assert!(before.origin.y.0 > 0.0, "the page starts below the bar: {before:?}");
    assert_eq!(held, before, "and stays there over a picture");
    assert_eq!(picture, Bounds { origin: Point::new(Points(0.0), Points(0.0)), size }, "which fills the whole page");
    Ok(())
}

/// An app whose parts each show their share of the window's picture.
struct Shared {
    app: Headless,
    window: Size<Points>,
    _tide: Tide,
}

impl Shared {
    /// Starts `root`, over the picture of the test `name`, in the environment `set` makes.
    fn start(name: &str, root: Root, set: impl FnOnce(&mut Environment)) -> Result<Self, String> {
        let _tide = Tide::of(name)?;
        let mut config = EngineConfig::new(root);
        set(&mut config.environment);
        let window = config.environment.window;
        config.viewport = window;
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:backdrop-picture >> nth=0")?;
        Ok(Self { app, window, _tide })
    }

    /// `parts` show the picture where the window has it.
    #[track_caller]
    fn is_one(&self, when: &str, parts: &[&str]) -> Result<(), String> {
        let whole = Bounds { origin: Point::new(Points(0.0), Points(0.0)), size: self.window };
        for part in parts {
            let picture = bounds(&self.app, &format!("id:{part} >> id:backdrop-picture"))?;
            assert_eq!(picture, whole, "{when}: the picture of `{part}` is the window's");
        }
        Ok(())
    }
}

/// The Stage's place in a frame, as wide as `width` says.
fn stage_of(width: impl Fn() -> f32 + 'static) -> View {
    let panel = panel_over_picture(view().absolute()).top_0().bottom_0().left_0().right_0().test_id("stage");
    view().relative().flex_shrink_0().overflow_hidden().style_with(move |s| s.w(px(width()))).child(panel)
}

#[test]
fn the_columns_of_a_tablet_show_one_picture() -> Result<(), String> {
    #[component]
    fn Tablet() -> impl IntoElement {
        choose_tide("tablet");
        crate::ui::tokens::take_the_systems_colours();
        leave_room_underneath();
        let (side_shown, stage_shown) = (signal(true), signal(false));
        let toggle = |id: &'static str, shown: Signal<bool>| {
            nsh_base::button().test_id(id).size(px(20.0)).on_press(move || shown.update(|on| *on = !*on))
        };
        let toggles = view().absolute().top_0().left_0().flex_row();
        let toggles = toggles.child(toggle("toggle-side", side_shown)).child(toggle("toggle-stage", stage_shown));
        let bar = || Some(PageBar::new(|| "Icebow".into()));
        let side = stack(stacked_over_picture("side", bar(), || {}, view().flex_1()), None::<View>);
        let pane = stack(pane_over_picture("pane", bar(), view().flex_1()), None::<View>);
        let stage = stage_of(move || match room::fold_posture() {
            _ if !stage_shown.get() => 0.0,
            room::FoldPosture::Book { right_width, .. } => right_width,
            _ => 400.0,
        });
        let framed = frame_with_swipes(
            Top::<View>::System,
            view().flex_1().test_id("side").child(side),
            view().flex_1().test_id("pane").child(pane),
            move || side_shown.get(),
            stage,
            || false,
            None::<View>,
            None::<View>,
            None::<View>,
            PaneSwipes { stage_open: Some(std::rc::Rc::new(move || stage_shown.get())), ..PaneSwipes::default() },
        );
        view().flex_1().relative().child(framed).child(toggles)
    }

    let set = |pose: Pose, env: &mut Environment| {
        pose.set(env);
        (env.safe_area.left, env.safe_area.right) = (Points(20.0), Points(30.0));
    };
    let mut shared = Shared::start("tablet", Root::of::<Tablet>(), |env| {
        (env.os, env.idiom) = (Os::Ios, Idiom::Phone);
        set(Pose::InnerLandscape, env);
    })?;
    for pose in [Pose::InnerLandscape, Pose::Book] {
        shared.app.set_environment("the pose", |env| set(pose, env))?;
        let said = |what: &str| format!("{pose:?}, {what}");
        assert!(bounds(&shared.app, "id:pane")?.origin.x.0 > 300.0, "the sidebar is beside the pane");
        shared.is_one(&said("the sidebar shown"), &["side", "pane"])?;
        shared.app.set_environment("the keyboard", |env| env.keyboard_height = Points(300.0))?;
        shared.is_one(&said("typing"), &["side", "pane"])?;
        shared.app.set_environment("no keyboard", |env| env.keyboard_height = Points(0.0))?;

        shared.app.press("id:toggle-side")?;
        shared.is_one(&said("the pane alone"), &["pane"])?;
        shared.app.press("id:toggle-stage")?;
        assert!(bounds(&shared.app, "id:stage")?.size.width.0 > 300.0, "the Stage is open");
        shared.is_one(&said("the Stage open"), &["pane", "stage"])?;
        shared.app.press("id:toggle-stage")?;
        shared.app.press("id:toggle-side")?;
    }
    Ok(())
}

#[test]
fn a_phones_page_shows_the_windows_picture() -> Result<(), String> {
    #[component]
    fn Phone() -> impl IntoElement {
        choose_tide("phone");
        crate::ui::tokens::take_the_systems_colours();
        leave_room_underneath();
        let bar = Some(PageBar::new(|| "Icebow".into()));
        let page = stack(stacked_over_picture("page", bar, || {}, view().flex_1()), None::<View>);
        frame(
            Top::<View>::System,
            view().flex_1().test_id("page").child(page),
            None::<View>,
            || true,
            None::<View>,
            || false,
            None::<View>,
            None::<View>,
            None::<View>,
        )
    }

    let mut shared = Shared::start("phone", Root::of::<Phone>(), |env| {
        (env.os, env.idiom) = (Os::Ios, Idiom::Phone);
        env.window = Size::new(Points(402.0), Points(874.0));
        (env.horizontal_size_class, env.vertical_size_class) = (Some(SizeClass::Compact), Some(SizeClass::Regular));
        (env.safe_area.top, env.safe_area.bottom) = (Points(62.0), Points(34.0));
    })?;
    shared.is_one("upright", &["page"])?;
    shared.app.set_environment("the keyboard", |env| env.keyboard_height = Points(336.0))?;
    shared.is_one("typing", &["page"])
}

#[test]
fn the_parts_of_a_computers_window_show_one_picture_over_its_status() -> Result<(), String> {
    const STATUS: f32 = 28.0;

    fn over_a_status() {
        choose_tide("computer");
        leave_room_underneath();
        provide_window_status(|| view().h(px(STATUS)).w_full().test_id("status"));
    }

    #[component]
    fn Wide() -> impl IntoElement {
        over_a_status();
        frame(
            Top::Split { lead: view(), pane: view() },
            view().flex_1(),
            view().flex_1(),
            || true,
            stage_of(|| 400.0),
            || false,
            None::<View>,
            None::<View>,
            None::<View>,
        )
    }

    #[component]
    fn Narrow() -> impl IntoElement {
        over_a_status();
        let page = stack(stacked_over_picture("page", None, || {}, view().flex_1()), None::<View>);
        frame(
            Top::Own(view().h(px(BAR))),
            view().flex_1().test_id("page").child(page),
            None::<View>,
            || true,
            None::<View>,
            || false,
            None::<View>,
            None::<View>,
            None::<View>,
        )
    }

    for (root, width, part) in [
        (nsh_testing::windowed_root::<Wide>(), 1400.0, "stage"),
        (nsh_testing::windowed_root::<Narrow>(), 600.0, "page"),
    ] {
        let shared = Shared::start("computer", root, |env| {
            env.os = Os::MacOs;
            env.window = Size::new(Points(width), Points(900.0));
        })?;
        let (part_at, status) = (bounds(&shared.app, &format!("id:{part}"))?, bounds(&shared.app, "id:status")?);
        assert_eq!(status.origin.y, Points(900.0 - STATUS), "the status is at the foot of the window");
        assert_eq!(part_at.origin.y.0 + part_at.size.height.0, 900.0 - STATUS, "`{part}` ends above it");
        shared.is_one("with a status", &[part])?;
    }
    Ok(())
}
