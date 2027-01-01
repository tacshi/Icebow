use crate::ui::room;
use nsh_base::{text_view::Parser, theme};
use nsh_core::{
    desktop::MenuRole,
    element::{FontAsset, desktop::MenuItem},
    platform::Os,
    prelude::*,
};

const DISPLAY: FontAsset = asset!("fonts/archivo/Archivo.ttf");
const MONO: FontAsset = asset!("fonts/jetbrains-mono/JetBrainsMono.ttf");

pub const STRONG: FontWeight = if cfg!(target_os = "macos") { FontWeight::MEDIUM } else { FontWeight::SEMIBOLD };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    Head,
    Title,
    Body,
    Step,
    Meta,
    Micro,
}

impl Type {
    pub(crate) fn size(self) -> f32 {
        match self {
            Type::Head => 20.0,
            Type::Title => 16.0,
            Type::Body => 14.0,
            Type::Step => 13.0,
            Type::Meta => 12.0,
            Type::Micro => 11.0,
        }
    }
}

pub fn path_line(path: impl IntoReactive<SharedString>) -> Text {
    mono(path, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG)
}

pub fn label(content: impl IntoReactive<SharedString>, step: Type) -> Text {
    let content = text(content).text_size(px(step.size()));
    if matches!(step, Type::Title | Type::Head) { content.font_weight(STRONG) } else { content }
}

pub(crate) fn display_family() -> SharedString {
    theme().font("font-display").map_or_else(|| DISPLAY.family.into(), SharedString::from)
}

pub(crate) fn mono_family() -> SharedString {
    theme().font_mono.clone().unwrap_or(MONO.family.into())
}

pub fn mono(content: impl IntoReactive<SharedString>, step: Type) -> Text {
    text(content).text_size(px(step.size())).font_family(mono_family)
}

/// The menu of a selection that offers `items`: after the system's Copy and Select All, which a menu
/// of the app's own replaces. The system's menu stays where there are none, and in browsers.
pub(crate) fn selection_menu(items: Vec<MenuItem>) -> Option<Vec<MenuItem>> {
    if items.is_empty() || os() == Os::Web {
        return None;
    }
    let system = [MenuItem::role(MenuRole::Copy), MenuItem::role(MenuRole::SelectAll), MenuItem::separator()];
    Some(system.into_iter().chain(items).collect())
}

pub fn code_tile(content: impl IntoReactive<SharedString>) -> View {
    view()
        .px_2p5()
        .py_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .child(mono(content, Type::Meta).selectable(true))
}

/// Markdown `words` as they read once shown: without markup, and without blank lines. Only for words
/// known to be Markdown, as it takes `[App]: words` for where a link goes and leaves it out.
pub(crate) fn unmarked(words: &str) -> String {
    let read = Parser::new().markdown(words).plain_text();
    let lines = read.lines().map(str::trim_end).filter(|line| !line.is_empty()).collect::<Vec<_>>();
    // A picture without a name, or a rule, has no words of its own.
    if lines.is_empty() { words.trim().to_owned() } else { lines.join("\n") }
}

pub fn quoted(content: impl IntoReactive<SharedString>) -> View {
    view()
        .border_l(px(3.0))
        .border_color(crate::ui::paint::BORDER)
        .pl_2p5()
        .child(label(content, Type::Step).number_of_lines(2_u32).text_color(crate::ui::paint::MUTED_FG))
}

pub fn heading(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .style_with(|s| s.text_size(px(if room::compact() { 22.0 } else { 26.0 })))
        .font_weight(FontWeight::SEMIBOLD)
        .font_family(display_family)
        .text_pretty()
}

pub fn printout(text: impl Fn() -> SharedString + 'static) -> impl IntoElement {
    scroll()
        .max_h(px(320.0))
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .child(view().p_2p5().child(mono(text, Type::Micro).selectable(true).text_color(crate::ui::paint::FOREGROUND)))
}

#[cfg(test)]
mod tests {
    use nsh_base::Theme;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;

    #[component]
    fn Menus() -> impl IntoElement {
        let items = |menu: Option<Vec<MenuItem>>| menu.map_or(0, |menu| menu.len());
        let (quoting, bare) = (selection_menu(vec![MenuItem::new("Quote")]), selection_menu(Vec::new()));
        text(format!("{} and {}", items(quoting), items(bare)))
    }

    #[test]
    fn a_selection_menu_keeps_the_systems_items_before_the_apps() -> Result<(), String> {
        let mut app = Headless::start(EngineConfig::new(Root::of::<Menus>())).map_err(|error| error.to_string())?;
        // Copy, Select All and a separator before Quote, and no menu of the app's own without items.
        app.wait_for("text:4 and 0")
    }

    #[test]
    fn the_theme_names_the_faces_the_app_ships() {
        const SANS: FontAsset = asset!("fonts/geist/Geist.ttf");
        let theme = Theme::from_json(include_str!("../../theme.json")).unwrap();
        assert_eq!(
            nsh_core::font_families(theme.font_sans.as_deref().unwrap()).next(),
            Some(nsh_core::FamilyName::Named(SANS.family)),
        );
        assert_eq!(
            nsh_core::font_families(theme.font_mono.as_deref().unwrap()).next(),
            Some(nsh_core::FamilyName::Named(MONO.family)),
        );
        assert_eq!(
            nsh_core::font_families(theme.font("font-display").as_deref().unwrap()).next(),
            Some(nsh_core::FamilyName::Named(DISPLAY.family)),
        );
        assert_eq!(DISPLAY.family, "Archivo");
    }

    #[component]
    fn FontChangeBench() -> impl IntoElement {
        crate::ui::tokens::take_the_systems_colours();
        let home = std::env::temp_dir().join(format!("icebow-text-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let prefs = crate::prefs::Prefs::start_with(home, true);
        let stage = signal(0_u8);
        let doc = "ProseLine `InlineCode`\n\n```rust\nCodeBlockLine\n```";
        let patch = "--- a/f.rs\n+++ b/f.rs\n@@ -1 +1 @@\n-OldDiff\n+NewDiff\n";
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .w_full()
                .h_full()
                .child(nsh_base::button().on_press(move || stage.set(1)).child(text("MountBench")))
                .child(
                    nsh_base::button()
                        .on_press(move || {
                            prefs.set_fonts(crate::prefs::Fonts {
                                latin: crate::prefs::LatinFont::Family("Inter".into()),
                                cjk: Some("Songti SC".into()),
                                mono: Some("Menlo".into()),
                            });
                            stage.set(2);
                        })
                        .child(text("SwitchFonts")),
                )
                .child(text(move || format!("stage:{}", stage.get())))
                .child(when(
                    move || stage.get() >= 1,
                    move || {
                        view()
                            .child(text("BodyLine"))
                            .child(heading("HeadingLine"))
                            .child(mono("MonoLine", Type::Body))
                            .child(nsh_base::text_view().markdown(doc))
                            .child(nsh_base::editor().value("EditorLine").read_only(true).h(px(60.0)))
                            .child(nsh_base::diff_view().patch(patch).h(px(120.0)))
                    },
                ))
        })
    }

    #[test]
    fn mounted_text_code_editor_and_diff_follow_font_changes() -> Result<(), String> {
        use std::{
            collections::HashMap,
            sync::{Arc, Mutex},
        };

        let base = Theme::from_json(include_str!("../../theme.json")).unwrap();
        let mut config = EngineConfig::new(Root::of::<FontChangeBench>().tokens(base.into()));
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(600.0), Points(800.0));
        config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.pause_clock()?;
        let fonts: Arc<Mutex<HashMap<String, Option<String>>>> = Arc::default();
        let seen = fonts.clone();
        app.observe(move |_, batch| {
            let mut map = seen.lock().unwrap();
            for item in &batch.items {
                if let nsh_core::MountItem::Text { text, .. } = item {
                    for span in &text.spans {
                        let content = text.text.get(span.start as usize..span.end as usize).unwrap_or("");
                        let family = span.style.font_family.map(|f| f.name().to_string());
                        for needle in [
                            "BodyLine",
                            "HeadingLine",
                            "MonoLine",
                            "ProseLine",
                            "InlineCode",
                            "CodeBlockLine",
                            "EditorLine",
                            "NewDiff",
                        ] {
                            if content.contains(needle) {
                                map.insert(needle.to_owned(), family.clone());
                            }
                        }
                    }
                }
            }
        });

        app.wait_for("text:stage:0")?;
        app.press("text:MountBench")?;
        for needle in ["BodyLine", "HeadingLine", "MonoLine", "ProseLine", "EditorLine", "NewDiff", "stage:1"] {
            app.wait_for(&format!("text:/{needle}/"))?;
        }
        app.run_for(std::time::Duration::from_millis(20))?;
        {
            let map = fonts.lock().unwrap();
            assert_eq!(map.get("BodyLine").and_then(Option::as_deref), Some("Geist, system-ui, sans-serif"));
            assert_eq!(map.get("HeadingLine").and_then(Option::as_deref), Some("Archivo, Geist, sans-serif"));
            assert_eq!(
                map.get("MonoLine").and_then(Option::as_deref),
                Some("'JetBrains Mono', ui-monospace, monospace")
            );
            assert_eq!(map.get("ProseLine").and_then(Option::as_deref), Some("Geist, system-ui, sans-serif"));
            assert_eq!(
                map.get("InlineCode").and_then(Option::as_deref),
                Some("'JetBrains Mono', ui-monospace, monospace")
            );
            assert_eq!(
                map.get("CodeBlockLine").and_then(Option::as_deref),
                Some("'JetBrains Mono', ui-monospace, monospace")
            );
            assert_eq!(
                map.get("EditorLine").and_then(Option::as_deref),
                Some("'JetBrains Mono', ui-monospace, monospace")
            );
            assert_eq!(
                map.get("NewDiff").and_then(Option::as_deref),
                Some("'JetBrains Mono', ui-monospace, monospace")
            );
        }

        app.press("text:SwitchFonts")?;
        app.wait_for("text:stage:2")?;
        app.run_for(std::time::Duration::from_millis(20))?;

        let want_sans = Some("\"Inter\", Geist, \"Songti SC\", system-ui, sans-serif");
        let want_display = Some("\"Inter\", Archivo, \"Songti SC\", Geist, sans-serif");
        let want_mono = Some("\"Menlo\", 'JetBrains Mono', \"Songti SC\", ui-monospace, monospace");
        let map = fonts.lock().unwrap();
        assert_eq!(map.get("BodyLine").and_then(Option::as_deref), want_sans);
        assert_eq!(map.get("HeadingLine").and_then(Option::as_deref), want_display);
        assert_eq!(map.get("MonoLine").and_then(Option::as_deref), want_mono);
        assert_eq!(map.get("ProseLine").and_then(Option::as_deref), want_sans);
        assert_eq!(map.get("InlineCode").and_then(Option::as_deref), want_mono);
        assert_eq!(map.get("CodeBlockLine").and_then(Option::as_deref), want_mono);
        assert_eq!(map.get("EditorLine").and_then(Option::as_deref), want_mono);
        assert_eq!(map.get("NewDiff").and_then(Option::as_deref), want_mono);

        let home = std::env::temp_dir().join(format!("icebow-text-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        Ok(())
    }

    struct FamilyWidthEngine;

    impl nsh_core::TextEngine for FamilyWidthEngine {
        type Prepared = (nsh_core::ApproxPrepared, f32);

        fn prepare(&self, text: &nsh_core::AttributedText) -> Self::Prepared {
            let family = text.spans.first().and_then(|s| s.style.font_family).map(|f| f.name()).unwrap_or_default();
            let is_cjk = !text.text.is_ascii();
            let scale = if is_cjk && family.contains("WideCjk") {
                1.75
            } else if family.contains("WideMono") {
                2.0
            } else {
                1.0
            };
            (nsh_core::ApproxTextEngine.prepare(text), scale)
        }

        fn measure(&self, prepared: &Self::Prepared, max_width: Option<Points>) -> Size<Points> {
            let size = nsh_core::ApproxTextEngine.measure(&prepared.0, max_width);
            Size::new(size.width * prepared.1, size.height)
        }

        fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> nsh_core::TextLayout {
            nsh_core::ApproxTextEngine.layout(&prepared.0, size)
        }
    }

    #[component]
    fn TerminalFontBench() -> impl IntoElement {
        crate::ui::tokens::take_the_systems_colours();
        let home = std::env::temp_dir().join(format!("icebow-term-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let prefs = crate::prefs::Prefs::start_with(home, true);
        let term_ref = component_ref::<nsh_base::Terminal>();
        let cols = signal(0_u32);
        let wrote = std::cell::Cell::new(false);
        let on_resize = move |event: &nsh_base::TerminalEvent| {
            if let nsh_base::TerminalEvent::Resize(c, _) = event {
                cols.set(*c);
                if !wrote.replace(true)
                    && let Some(api) = term_ref.api::<nsh_base::TerminalApi>()
                {
                    api.write("ab中文cd\r\n".to_owned());
                }
            }
        };
        view()
            .w_full()
            .h_full()
            .child(nsh_base::terminal().component_ref(&term_ref).w(px(400.0)).h(px(120.0)).on_resize(on_resize))
            .child(text(move || format!("cols:{}", cols.get())))
            .child(
                nsh_base::button()
                    .on_press(move || {
                        let mut fonts = prefs.fonts();
                        fonts.mono = Some("WideMono".into());
                        prefs.set_fonts(fonts);
                    })
                    .child(text("UseWideMono")),
            )
            .child(
                nsh_base::button()
                    .on_press(move || {
                        let mut fonts = prefs.fonts();
                        fonts.cjk = Some("WideCjk".into());
                        prefs.set_fonts(fonts);
                    })
                    .child(text("UseWideCjk")),
            )
    }

    #[test]
    fn an_open_terminal_remeasures_cells_and_advances_when_fonts_change() -> Result<(), String> {
        use std::sync::{Arc, Mutex};

        let base = Theme::from_json(include_str!("../../theme.json")).unwrap();
        let mut config = EngineConfig::new(Root::of::<TerminalFontBench>().tokens(base.into()));
        config.viewport = Size::new(Points(500.0), Points(300.0));
        config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = Headless::start_with_text_engine(config, || FamilyWidthEngine).map_err(|e| e.to_string())?;
        app.pause_clock()?;
        type CjkStyle = (Option<String>, f32);
        let cjk_style: Arc<Mutex<Option<CjkStyle>>> = Arc::default();
        let seen = cjk_style.clone();
        app.observe(move |_, batch| {
            let mut slot = seen.lock().unwrap();
            for item in &batch.items {
                if let nsh_core::MountItem::Text { text, .. } = item
                    && text.text.contains('中')
                    && let Some(span) = text.spans.first()
                {
                    *slot = Some((span.style.font_family.map(|f| f.name().to_string()), span.style.letter_spacing.0));
                }
            }
        });

        app.wait_for("text:/ab/")?;
        let read_cols = |app: &Headless| -> u32 {
            app.screen()
                .texts()
                .into_iter()
                .find_map(|t| t.strip_prefix("cols:")?.parse().ok())
                .expect("cols label present")
        };
        let initial_cols = read_cols(&app);
        assert!(initial_cols > 20, "initial terminal grid sized: {initial_cols}");
        let (initial_family, initial_spacing) = cjk_style.lock().unwrap().clone().expect("CJK segment mounted");
        assert_eq!(initial_family.as_deref(), Some("'JetBrains Mono', ui-monospace, monospace"));

        // Switching font_mono to a wider font re-measures cell_width and shrinks the column count.
        app.press("text:UseWideMono")?;
        app.run_for(std::time::Duration::from_millis(150))?;
        let wide_cols = read_cols(&app);
        assert!(wide_cols < initial_cols, "expected fewer columns for wider mono font: {wide_cols} vs {initial_cols}");
        let (mono_family, mono_spacing) = cjk_style.lock().unwrap().clone().expect("CJK segment updated");
        assert_eq!(mono_family.as_deref(), Some("\"WideMono\", 'JetBrains Mono', ui-monospace, monospace"));

        // Switching font_cjk changes the CJK grapheme advance without keeping the old font's cached advance.
        app.press("text:UseWideCjk")?;
        app.run_for(std::time::Duration::from_millis(50))?;
        let (cjk_family, cjk_spacing) = cjk_style.lock().unwrap().clone().expect("CJK segment re-measured");
        assert_eq!(cjk_family.as_deref(), Some("\"WideMono\", 'JetBrains Mono', \"WideCjk\", ui-monospace, monospace"));
        assert!(
            (cjk_spacing - mono_spacing).abs() > 0.5 && (cjk_spacing - initial_spacing).abs() > 0.5,
            "expected CJK letter spacing to reflect new advance: initial={initial_spacing}, mono={mono_spacing}, cjk={cjk_spacing}"
        );

        let home = std::env::temp_dir().join(format!("icebow-term-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_medium_weight_is_not_bold_in_a_font_without_a_medium_face() {
        use nsh_core::{AttributedText, FontFamily, ResolvedTextStyle, TextEngine};

        let engine = nsh_platform_macos::CoreTextEngine::default();
        let width = |family: &str, font_weight: u16| {
            let mut text = AttributedText::default();
            let style =
                ResolvedTextStyle { font_weight, font_family: Some(FontFamily::new(family)), ..Default::default() };
            text.push("Appearance and Permissions", style);
            engine.measure(&engine.prepare(&text), None).width.0
        };
        for family in ["Georgia", "Arial", "Verdana"] {
            assert_eq!(width(family, 500), width(family, 400), "{family} has only a regular and a bold face");
            assert!(width(family, 600) > width(family, 400), "{family} is bold where it should be");
        }
        let medium = width("Helvetica Neue", 500);
        assert!(medium != width("Helvetica Neue", 400), "a medium face is taken where there is one");
        assert!(medium != width("Helvetica Neue", 700));
    }
}
