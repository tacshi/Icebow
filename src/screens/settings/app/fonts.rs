//! Choosing the fonts Icebow's words are drawn in.

use std::{
    future::Future,
    sync::{Mutex, PoisonError},
};

use icebow_ground::{IN_BROWSER, fonts::Installed, off_thread};
use nsh_core::{platform::Os, prelude::*};

use crate::{
    desk::Desk,
    i18n::{Tr, l, tr},
    prefs::{Fonts, LatinFont},
    ui::{SearchPick, quote_family, rule, searchable_pick, setting},
};

const DEFAULT_KEY: &str = "default";
const SAME_AS_CJK_KEY: &str = "same_as_cjk";
const FAMILY_PREFIX: &str = "family:";

/// The fonts found last, shown at once while they are looked for again.
static FOUND: Mutex<Vec<Installed>> = Mutex::new(Vec::new());

#[derive(Clone, PartialEq, Eq)]
enum FontList {
    Loading,
    Loaded(Vec<Installed>),
}

impl FontList {
    fn fonts(&self) -> &[Installed] {
        match self {
            FontList::Loading => &[],
            FontList::Loaded(fonts) => fonts,
        }
    }
}

fn family_key(family: &str) -> SharedString {
    format!("{FAMILY_PREFIX}{family}").into()
}

fn display_name(font: &Installed) -> SharedString {
    if font.name.is_empty() { font.family.clone().into() } else { font.name.clone().into() }
}

fn installed_pick(font: &Installed) -> SearchPick {
    SearchPick::new(family_key(&font.family), display_name(font))
        .search(font.family.clone())
        .font_family(quote_family(&font.family))
}

fn family_label(family: &SharedString, installed: &[Installed]) -> SharedString {
    installed.iter().find(|f| f.family == family.as_str()).map_or_else(|| family.clone(), display_name)
}

fn latin_choices(current: &Fonts, installed: &[Installed]) -> Vec<SearchPick> {
    let cjk_has_latin = current.cjk.as_deref().is_some_and(|cjk| installed.iter().any(|f| f.family == cjk && f.latin));
    let mut picks = Vec::with_capacity(installed.len() + 2);
    picks.push(SearchPick::new(DEFAULT_KEY, tr("settings.appearance.fonts.default")));
    if cjk_has_latin {
        picks.push(SearchPick::new(SAME_AS_CJK_KEY, tr("settings.appearance.fonts.same_as_cjk")));
    }
    picks.extend(installed.iter().filter(|f| f.latin && !f.cjk).map(installed_pick));
    picks
}

fn cjk_choices(installed: &[Installed]) -> Vec<SearchPick> {
    let mut picks = Vec::with_capacity(installed.len() + 1);
    picks.push(SearchPick::new(DEFAULT_KEY, tr("settings.appearance.fonts.default")));
    picks.extend(installed.iter().filter(|f| f.cjk).map(installed_pick));
    picks
}

fn mono_choices(installed: &[Installed]) -> Vec<SearchPick> {
    let mut picks = Vec::with_capacity(installed.len() + 1);
    picks.push(SearchPick::new(DEFAULT_KEY, tr("settings.appearance.fonts.default")));
    picks.extend(installed.iter().filter(|f| f.mono).map(installed_pick));
    picks
}

fn latin_key(fonts: &Fonts) -> SharedString {
    match &fonts.latin {
        LatinFont::Own => DEFAULT_KEY.into(),
        LatinFont::SameAsCjk => SAME_AS_CJK_KEY.into(),
        LatinFont::Family(family) => family_key(family),
    }
}

fn latin_label(fonts: &Fonts, installed: &[Installed]) -> SharedString {
    match &fonts.latin {
        LatinFont::Own => tr("settings.appearance.fonts.default"),
        LatinFont::SameAsCjk => tr("settings.appearance.fonts.same_as_cjk"),
        LatinFont::Family(family) => family_label(family, installed),
    }
}

fn optional_key(chosen: Option<&SharedString>) -> SharedString {
    chosen.map_or_else(|| DEFAULT_KEY.into(), |family| family_key(family))
}

fn optional_label(chosen: Option<&SharedString>, installed: &[Installed]) -> SharedString {
    chosen.map_or_else(|| tr("settings.appearance.fonts.default"), |family| family_label(family, installed))
}

fn apply_latin(current: Fonts, key: &str) -> Fonts {
    let latin = if key == SAME_AS_CJK_KEY {
        LatinFont::SameAsCjk
    } else if let Some(family) = key.strip_prefix(FAMILY_PREFIX) {
        LatinFont::Family(family.to_owned().into())
    } else {
        LatinFont::Own
    };
    Fonts { latin, ..current }
}

fn apply_cjk(current: Fonts, key: &str, installed: &[Installed]) -> Fonts {
    let cjk: Option<SharedString> = key.strip_prefix(FAMILY_PREFIX).map(|f| f.to_owned().into());
    let cjk_has_latin = cjk.as_deref().is_some_and(|family| installed.iter().any(|f| f.family == family && f.latin));
    let latin = if current.latin == LatinFont::SameAsCjk && !cjk_has_latin { LatinFont::Own } else { current.latin };
    Fonts { latin, cjk, ..current }
}

fn apply_mono(current: Fonts, key: &str) -> Fonts {
    let mono: Option<SharedString> = key.strip_prefix(FAMILY_PREFIX).map(|f| f.to_owned().into());
    Fonts { mono, ..current }
}

/// The rows that choose the Latin font, the Chinese, Japanese and Korean one, and the
/// fixed-width one for code and the terminal.
pub(super) fn font_rows(desk: Desk) -> impl IntoElement {
    if IN_BROWSER || os() == Os::Android {
        return font_rows_state(desk, signal(FontList::Loaded(Vec::new()))).into_element();
    }
    let found = FOUND.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let list = signal(if found.is_empty() { FontList::Loading } else { FontList::Loaded(found) });
    font_rows_loading(desk, list, || async {
        let look = || {
            let fonts = icebow_ground::fonts::installed();
            FOUND.lock().unwrap_or_else(PoisonError::into_inner).clone_from(&fonts);
            fonts
        };
        off_thread(look).await.unwrap_or_default()
    })
    .into_element()
}

fn font_rows_loading<F, Fut>(desk: Desk, list: Signal<FontList>, load: F) -> impl IntoElement
where
    F: FnOnce() -> Fut + 'static,
    Fut: Future<Output = Vec<Installed>> + 'static,
{
    drop(spawn(async move {
        let loaded = load().await;
        let _ = list.try_set(FontList::Loaded(loaded));
    }));
    font_rows_state(desk, list)
}

#[cfg(test)]
fn font_rows_with(desk: Desk, installed: Vec<Installed>) -> impl IntoElement {
    font_rows_state(desk, signal(FontList::Loaded(installed)))
}

fn font_rows_state(desk: Desk, list: Signal<FontList>) -> impl IntoElement {
    let prefs = desk.prefs();
    let shown = computed(move || list.with(|state| !matches!(state, FontList::Loaded(items) if items.is_empty())));
    when(
        move || shown.get(),
        move || {
            let latin_picker = searchable_pick(
                l("settings.appearance.fonts.latin"),
                l("settings.appearance.fonts.search"),
                l("settings.appearance.fonts.no_match"),
                move || {
                    let current = prefs.fonts();
                    list.with(|list| latin_choices(&current, list.fonts()))
                },
                move || latin_key(&prefs.fonts()),
                move || {
                    let current = prefs.fonts();
                    list.with(|list| latin_label(&current, list.fonts()))
                },
                || false,
                move |key| prefs.set_fonts(apply_latin(prefs.fonts(), key)),
            );

            let cjk_picker = searchable_pick(
                l("settings.appearance.fonts.cjk"),
                l("settings.appearance.fonts.search"),
                l("settings.appearance.fonts.no_match"),
                move || list.with(|list| cjk_choices(list.fonts())),
                move || optional_key(prefs.fonts().cjk.as_ref()),
                move || {
                    let current = prefs.fonts();
                    list.with(|list| optional_label(current.cjk.as_ref(), list.fonts()))
                },
                || false,
                move |key| {
                    let next = list.with_untracked(|list| apply_cjk(prefs.fonts(), key, list.fonts()));
                    prefs.set_fonts(next);
                },
            );

            let mono_picker = searchable_pick(
                l("settings.appearance.fonts.mono"),
                l("settings.appearance.fonts.search"),
                l("settings.appearance.fonts.no_match"),
                move || list.with(|list| mono_choices(list.fonts())),
                move || optional_key(prefs.fonts().mono.as_ref()),
                move || {
                    let current = prefs.fonts();
                    list.with(|list| optional_label(current.mono.as_ref(), list.fonts()))
                },
                || false,
                move |key| prefs.set_fonts(apply_mono(prefs.fonts(), key)),
            );

            view()
                .child(rule())
                .child(setting(Tr("settings.appearance.fonts.latin"), "", latin_picker, false))
                .child(rule())
                .child(setting(Tr("settings.appearance.fonts.cjk"), "", cjk_picker, false))
                .child(rule())
                .child(setting(Tr("settings.appearance.fonts.mono"), "", mono_picker, false))
        },
    )
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    };

    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;
    use tokio::sync::oneshot;

    use super::*;
    use crate::{
        i18n::translations,
        prefs::chosen_fonts,
        ui::{Type, grouped_here, label},
    };

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn fresh_desk(tag: &str) -> Desk {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!("icebow-settings-fonts-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        Desk::test_with_homes(std::slice::from_ref(&home))
    }

    fn font(family: &str, name: &str, latin: bool, cjk: bool, mono: bool) -> Installed {
        Installed { family: family.to_owned(), name: name.to_owned(), latin, cjk, mono }
    }

    fn sample_fonts() -> Vec<Installed> {
        vec![
            font("Inter", "Inter", true, false, false),
            font("JetBrains Mono", "JetBrains Mono", true, false, true),
            font("PingFang SC", "苹方-简", true, true, false),
            font("Kana Only", "かな専用", false, true, false),
            font("Sarasa Mono SC", "更纱黑体 Mono SC", true, true, true),
        ]
    }

    fn fonts_summary(desk: Desk) -> impl Fn() -> SharedString + Copy {
        move || {
            let f = desk.prefs().fonts();
            let latin = match &f.latin {
                LatinFont::Own => "own".to_owned(),
                LatinFont::SameAsCjk => "same".to_owned(),
                LatinFont::Family(name) => format!("fam:{name}"),
            };
            let cjk = f.cjk.as_deref().unwrap_or("none");
            let mono = f.mono.as_deref().unwrap_or("none");
            SharedString::from(format!("state latin={latin} cjk={cjk} mono={mono}"))
        }
    }

    fn desktop_app<C: Component<Props = ()>>(root: Root) -> Headless {
        let _ = std::marker::PhantomData::<C>;
        let mut config = EngineConfig::new(root.translations(translations()));
        config.environment.os = Os::MacOs;
        config.environment.reduce_motion = true;
        config.viewport = nsh_core::Size::new(Points(720.0), Points(640.0));
        Headless::start(config).unwrap()
    }

    #[test]
    fn each_row_offers_its_own_families_and_same_as_cjk_follows_cjk_latin() {
        #[component]
        fn Bench() -> impl IntoElement {
            let desk = fresh_desk("offers");
            let summary = fonts_summary(desk);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .size_full()
                    .p_4()
                    .gap_2()
                    .child(label(summary, Type::Micro))
                    .child(font_rows_with(desk, sample_fonts()))
            })
        }

        let mut app = desktop_app::<Bench>(Root::of::<Bench>());
        app.wait_for("text:state latin=own cjk=none mono=none").unwrap();

        // Latin font starts without "Same as CJK font", includes Latin-only families, and leaves
        // out dual Latin+CJK families and CJK-only families.
        app.press("label:Latin font: Default").unwrap();
        app.wait_for("label:Search fonts").unwrap();
        app.wait_for("label:Latin font: Default").unwrap();
        app.wait_for("label:Latin font: Inter").unwrap();
        app.wait_for("label:Latin font: JetBrains Mono").unwrap();
        assert!(!app.screen().shows("Same as CJK font"));
        assert!(!app.screen().shows("苹方-简"));
        assert!(!app.screen().shows("かな専用"));
        assert!(!app.screen().shows("更纱黑体 Mono SC"));
        app.press_key("escape").unwrap();
        app.wait_for_gone("label:Search fonts", std::time::Duration::from_secs(2)).unwrap();

        // CJK row offers Default and every CJK family (with or without Latin or mono).
        app.press("label:Chinese, Japanese and Korean font: Default").unwrap();
        app.wait_for("label:Search fonts").unwrap();
        app.wait_for("label:Chinese, Japanese and Korean font: 苹方-简").unwrap();
        app.wait_for("label:Chinese, Japanese and Korean font: かな専用").unwrap();
        app.wait_for("label:Chinese, Japanese and Korean font: 更纱黑体 Mono SC").unwrap();
        assert!(!app.screen().shows("Inter"));
        assert!(!app.screen().shows("JetBrains Mono"));
        app.press("label:Chinese, Japanese and Korean font: 苹方-简").unwrap();
        app.wait_for("text:state latin=own cjk=PingFang SC mono=none").unwrap();

        // Once a CJK font with Latin letters is chosen, Latin offers "Same as CJK font".
        app.press("label:Latin font: Default").unwrap();
        app.wait_for("label:Latin font: Same as CJK font").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for_gone("label:Search fonts", std::time::Duration::from_secs(2)).unwrap();

        // Code and terminal row offers Default and all mono families, including CJK mono families.
        app.press("label:Code and terminal font: Default").unwrap();
        app.wait_for("label:Code and terminal font: JetBrains Mono").unwrap();
        app.wait_for("label:Code and terminal font: 更纱黑体 Mono SC").unwrap();
        assert!(!app.screen().shows("Inter"));
        assert!(!app.screen().shows("かな専用"));
    }

    #[test]
    fn search_matches_name_and_family_case_insensitively_and_escape_clears_then_closes() {
        #[component]
        fn Bench() -> impl IntoElement {
            let desk = fresh_desk("search");
            nsh_core::element::desktop::window()
                .id("main")
                .open(true)
                .content(move || view().size_full().p_4().child(font_rows_with(desk, sample_fonts())))
        }

        let mut app = desktop_app::<Bench>(Root::of::<Bench>());
        app.wait_for("label:Chinese, Japanese and Korean font: Default").unwrap();
        app.press("label:Chinese, Japanese and Korean font: Default").unwrap();
        app.wait_for("label:Search fonts").unwrap();

        // Search by English family identifier (case-insensitive) finds the localized display name.
        app.type_text("label:Search fonts", "PINGFANG").unwrap();
        app.wait_for("label:Chinese, Japanese and Korean font: 苹方-简").unwrap();
        assert!(!app.screen().shows("かな専用"));
        assert!(!app.screen().shows("更纱黑体 Mono SC"));

        // First Escape clears the query while keeping the picker open.
        app.press_key("escape").unwrap();
        app.wait_for("label:Chinese, Japanese and Korean font: かな専用").unwrap();
        assert!(app.screen().shows("Search fonts") || app.screen().matches("label:Search fonts").unwrap());

        // Search by localized display name also matches.
        app.type_text("label:Search fonts", "かな").unwrap();
        app.wait_for("label:Chinese, Japanese and Korean font: かな専用").unwrap();
        assert!(!app.screen().shows("苹方-简"));

        // Unmatched query shows the empty state.
        app.clear("label:Search fonts").unwrap();
        app.type_text("label:Search fonts", "no-such-font").unwrap();
        app.wait_for("text:No fonts match").unwrap();

        // Escape clears the unmatched query, and a second Escape closes the popover.
        app.press_key("escape").unwrap();
        app.wait_for("label:Chinese, Japanese and Korean font: 苹方-简").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for_gone("label:Search fonts", std::time::Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn choosing_each_row_keeps_the_others_and_supports_keyboard_arrows_and_return() {
        #[component]
        fn Bench() -> impl IntoElement {
            let desk = fresh_desk("keep");
            let summary = fonts_summary(desk);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .size_full()
                    .p_4()
                    .gap_2()
                    .child(label(summary, Type::Micro))
                    .child(font_rows_with(desk, sample_fonts()))
            })
        }

        let mut app = desktop_app::<Bench>(Root::of::<Bench>());
        app.wait_for("text:state latin=own cjk=none mono=none").unwrap();

        // Choose Latin via Down + Return (moves from Default -> Inter).
        app.press("label:Latin font: Default").unwrap();
        app.wait_for("label:Search fonts").unwrap();
        app.press_key("down").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("text:state latin=fam:Inter cjk=none mono=none").unwrap();
        app.wait_for_gone("label:Search fonts", std::time::Duration::from_secs(2)).unwrap();

        // Choose CJK -> keeps Latin.
        app.press("label:Chinese, Japanese and Korean font: Default").unwrap();
        app.press("label:Chinese, Japanese and Korean font: 苹方-简").unwrap();
        app.wait_for("text:state latin=fam:Inter cjk=PingFang SC mono=none").unwrap();

        // Choose Code and terminal -> keeps both Latin and CJK.
        app.press("label:Code and terminal font: Default").unwrap();
        app.press("label:Code and terminal font: 更纱黑体 Mono SC").unwrap();
        app.wait_for("text:state latin=fam:Inter cjk=PingFang SC mono=Sarasa Mono SC").unwrap();

        // Changing Latin again keeps CJK and mono.
        app.press("label:Latin font: Inter").unwrap();
        app.press("label:Latin font: JetBrains Mono").unwrap();
        app.wait_for("text:state latin=fam:JetBrains Mono cjk=PingFang SC mono=Sarasa Mono SC").unwrap();
    }

    #[test]
    fn same_as_cjk_reverts_to_own_in_the_same_set_fonts_call_when_cjk_has_no_latin_or_resets() {
        static TRANSITIONS: OnceLock<Mutex<Vec<Fonts>>> = OnceLock::new();
        TRANSITIONS.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap().clear();

        #[component]
        fn Bench() -> impl IntoElement {
            let desk = fresh_desk("same-as-cjk");
            desk.prefs().set_fonts(Fonts {
                latin: LatinFont::SameAsCjk,
                cjk: Some("PingFang SC".into()),
                mono: Some("JetBrains Mono".into()),
            });
            effect(move || {
                let now = chosen_fonts();
                TRANSITIONS.get().unwrap().lock().unwrap().push(now);
            });
            let summary = fonts_summary(desk);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .size_full()
                    .p_4()
                    .gap_2()
                    .child(label(summary, Type::Micro))
                    .child(font_rows_with(desk, sample_fonts()))
            })
        }

        let mut app = desktop_app::<Bench>(Root::of::<Bench>());
        app.wait_for("text:state latin=same cjk=PingFang SC mono=JetBrains Mono").unwrap();
        app.wait_for("label:Latin font: Same as CJK font").unwrap();

        // Switching to another CJK font that also has Latin keeps SameAsCjk.
        app.press("label:Chinese, Japanese and Korean font: 苹方-简").unwrap();
        app.press("label:Chinese, Japanese and Korean font: 更纱黑体 Mono SC").unwrap();
        app.wait_for("text:state latin=same cjk=Sarasa Mono SC mono=JetBrains Mono").unwrap();

        // Switching to a CJK-only font resets Latin to Own in the same set_fonts call.
        TRANSITIONS.get().unwrap().lock().unwrap().clear();
        app.press("label:Chinese, Japanese and Korean font: 更纱黑体 Mono SC").unwrap();
        app.press("label:Chinese, Japanese and Korean font: かな専用").unwrap();
        app.wait_for("text:state latin=own cjk=Kana Only mono=JetBrains Mono").unwrap();
        app.wait_for("label:Latin font: Default").unwrap();
        assert_eq!(
            *TRANSITIONS.get().unwrap().lock().unwrap(),
            vec![Fonts { latin: LatinFont::Own, cjk: Some("Kana Only".into()), mono: Some("JetBrains Mono".into()) }],
            "must update Latin and CJK atomically in one set_fonts call"
        );

        // Going back to Default from SameAsCjk also resets Latin to Own in one set_fonts call.
        app.press("label:Chinese, Japanese and Korean font: かな専用").unwrap();
        app.press("label:Chinese, Japanese and Korean font: 苹方-简").unwrap();
        app.press("label:Latin font: Default").unwrap();
        app.press("label:Latin font: Same as CJK font").unwrap();
        app.wait_for("text:state latin=same cjk=PingFang SC mono=JetBrains Mono").unwrap();

        TRANSITIONS.get().unwrap().lock().unwrap().clear();
        app.press("label:Chinese, Japanese and Korean font: 苹方-简").unwrap();
        app.press("label:Chinese, Japanese and Korean font: Default").unwrap();
        app.wait_for("text:state latin=own cjk=none mono=JetBrains Mono").unwrap();
        assert_eq!(
            *TRANSITIONS.get().unwrap().lock().unwrap(),
            vec![Fonts { latin: LatinFont::Own, cjk: None, mono: Some("JetBrains Mono".into()) }]
        );
    }

    #[test]
    fn missing_chosen_family_still_shows_in_row_and_can_be_changed() {
        #[component]
        fn Bench() -> impl IntoElement {
            let desk = fresh_desk("missing");
            desk.prefs().set_fonts(Fonts {
                latin: LatinFont::Family("Removed Sans".into()),
                cjk: Some("Removed Mincho".into()),
                mono: Some("Removed Mono".into()),
            });
            let summary = fonts_summary(desk);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .size_full()
                    .p_4()
                    .gap_2()
                    .child(label(summary, Type::Micro))
                    .child(font_rows_with(desk, sample_fonts()))
            })
        }

        let mut app = desktop_app::<Bench>(Root::of::<Bench>());
        app.wait_for("label:Latin font: Removed Sans").unwrap();
        app.wait_for("label:Chinese, Japanese and Korean font: Removed Mincho").unwrap();
        app.wait_for("label:Code and terminal font: Removed Mono").unwrap();

        // Opening the Latin picker allows switching away from the uninstalled family.
        app.press("label:Latin font: Removed Sans").unwrap();
        app.wait_for("label:Latin font: Inter").unwrap();
        assert!(!app.screen().shows("label:Latin font: Removed Sans >> nth=1"));
        app.press("label:Latin font: Inter").unwrap();
        app.wait_for("text:state latin=fam:Inter cjk=Removed Mincho mono=Removed Mono").unwrap();
        app.wait_for("label:Latin font: Inter").unwrap();
    }

    #[test]
    fn loading_shows_current_choice_and_empty_list_renders_no_rows_or_divider() {
        let (tx, rx) = oneshot::channel::<Vec<Installed>>();
        let rx_slot = Arc::new(Mutex::new(Some(rx)));
        static LOADER: OnceLock<Mutex<Option<oneshot::Receiver<Vec<Installed>>>>> = OnceLock::new();
        *LOADER.get_or_init(|| Mutex::new(None)).lock().unwrap() = rx_slot.lock().unwrap().take();

        #[component]
        fn Bench() -> impl IntoElement {
            let desk = fresh_desk("empty");
            desk.prefs().set_fonts(Fonts {
                latin: LatinFont::Family("Inter".into()),
                cjk: Some("PingFang SC".into()),
                mono: None,
            });
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let rx = LOADER.get().unwrap().lock().unwrap().take().unwrap();
                view()
                    .w_full()
                    .test_id("card")
                    .child(view().h(px(40.0)).test_id("above").child(text("Text size")))
                    .child(font_rows_loading(desk, signal(FontList::Loading), move || async move {
                        rx.await.unwrap_or_default()
                    }))
            })
        }

        let mut app = desktop_app::<Bench>(Root::of::<Bench>());

        // While loading, the rows are present and display the current choices.
        app.wait_for("label:Latin font: Inter").unwrap();
        app.wait_for("label:Chinese, Japanese and Korean font: PingFang SC").unwrap();
        app.wait_for("label:Code and terminal font: Default").unwrap();

        // When installed() resolves empty, all font rows and dividers vanish.
        tx.send(Vec::new()).unwrap();
        app.wait_for_gone("label:Latin font: Inter", std::time::Duration::from_secs(2)).unwrap();
        assert!(!app.screen().shows("Latin font"));
        assert!(!app.screen().shows("Chinese, Japanese and Korean font"));
        assert!(!app.screen().shows("Code and terminal font"));
        let card_h = app.screen().layout("id:card").unwrap().unwrap().bounds.size.height.0;
        assert!((card_h - 40.0).abs() <= 0.5, "no rows or divider should add height when empty: {card_h}");
    }

    #[test]
    fn opening_reveals_chosen_font_in_virtualized_list_and_mobile_uses_sheet() {
        fn many_fonts() -> Vec<Installed> {
            (0..120).map(|i| font(&format!("Font {i:03}"), &format!("Font {i:03}"), true, false, false)).collect()
        }

        #[component]
        fn ManyBench() -> impl IntoElement {
            let desk = fresh_desk("many");
            desk.prefs().set_fonts(Fonts { latin: LatinFont::Family("Font 095".into()), cjk: None, mono: None });
            nsh_core::element::desktop::window()
                .id("main")
                .open(true)
                .content(move || view().size_full().p_4().child(font_rows_with(desk, many_fonts())))
        }

        let mut app = desktop_app::<ManyBench>(Root::of::<ManyBench>());
        app.wait_for("label:Latin font: Font 095").unwrap();
        app.press("label:Latin font: Font 095").unwrap();
        app.wait_for("label:Search fonts").unwrap();
        app.wait_for("label:Latin font: Font 095 >> nth=0").unwrap();
        let texts = app.screen().texts();
        assert!(texts.contains(&"Font 095"), "chosen font must be revealed in view: {texts:?}");
        assert!(texts.len() < 70, "virtualized list must not materialize all 120 rows at once: {}", texts.len());

        #[component]
        fn MobileBench() -> impl IntoElement {
            grouped_here();
            let desk = fresh_desk("mobile");
            let summary = fonts_summary(desk);
            view()
                .size_full()
                .p_4()
                .gap_2()
                .child(label(summary, Type::Micro))
                .child(font_rows_with(desk, sample_fonts()))
        }

        let mut mobile_cfg = EngineConfig::new(Root::of::<MobileBench>().translations(translations()));
        mobile_cfg.environment.os = Os::Ios;
        mobile_cfg.environment.reduce_motion = true;
        mobile_cfg.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
        let mut mobile = Headless::start(mobile_cfg).unwrap();
        mobile.wait_for("label:Latin font: Default").unwrap();
        mobile.press("label:Latin font: Default").unwrap();
        mobile.wait_for("id:done-choosing").unwrap();
        mobile.wait_for("label:Search fonts").unwrap();
        mobile.press("label:Latin font: Inter").unwrap();
        mobile.wait_for("text:state latin=fam:Inter cjk=none mono=none").unwrap();
        mobile.wait_for_gone("id:done-choosing", std::time::Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn a_sheet_that_gets_shorter_keeps_the_chosen_font_in_view() {
        #[component]
        fn Bench() -> impl IntoElement {
            grouped_here();
            let desk = fresh_desk("shorter-sheet");
            desk.prefs().set_fonts(Fonts { latin: LatinFont::Family("Font 060".into()), cjk: None, mono: None });
            let fonts = (0..120).map(|i| font(&format!("Font {i:03}"), &format!("Font {i:03}"), true, false, false));
            view().size_full().child(font_rows_with(desk, fonts.collect::<Vec<_>>()))
        }

        let mut config = EngineConfig::new(Root::of::<Bench>().translations(translations()));
        config.environment.os = Os::Ios;
        config.environment.reduce_motion = true;
        config.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Latin font: Font 060").unwrap();
        app.press("label:Latin font: Font 060").unwrap();
        app.wait_for("role:option[Latin font: Font 060]").unwrap();
        for height in [844.0, 480.0] {
            app.set_viewport(nsh_core::Size::new(Points(390.0), Points(height))).unwrap();
            app.settle();
            let bounds = |what: &str| app.screen().layout(what).unwrap().unwrap_or_else(|| panic!("no {what}")).bounds;
            let (list, row) = (bounds("role:listbox[Latin font]"), bounds("role:option[Latin font: Font 060]"));
            let foot = |b: &Bounds<Points>| b.origin.y.0 + b.size.height.0;
            assert!(
                row.origin.y.0 >= list.origin.y.0 && foot(&row) <= foot(&list),
                "{height}: the chosen font at {row:?} is within the list at {list:?}"
            );
        }
    }
}
