//! Localized metadata for Icebow's bundled first-party plugins (`plugins/*/icebow-plugin.json`).
//!
//! `icebowd` sends each plugin's English manifest fields over `icebow/2` so one host can serve
//! clients in different languages. When a field matches the bundled English text for a built-in
//! plugin, these helpers resolve it through the active UI locale catalog; custom or locally
//! edited manifests pass through untouched.

use nsh_core::prelude::SharedString;

use super::{en_catalog, tr};

fn lookup_matching(key: &str, raw: &str) -> SharedString {
    if raw.is_empty() {
        return SharedString::default();
    }
    if en_catalog().get(key).is_some_and(|english| english == raw) {
        tr(key)
    } else {
        SharedString::from(raw.to_owned())
    }
}

pub(crate) fn plugin_name(plugin_id: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.name"), raw)
}

pub(crate) fn plugin_description(plugin_id: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.description"), raw)
}

pub(crate) fn plugin_canvas_slug(plugin_id: &str, canvas_id: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.canvases.{canvas_id}.slug"), canvas_id)
}

pub(crate) fn plugin_canvas_title(plugin_id: &str, canvas_id: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.canvases.{canvas_id}.title"), raw)
}

pub(crate) fn plugin_dock_label(plugin_id: &str, dock_id: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.dock.{dock_id}.label"), raw)
}

pub(crate) fn plugin_source_label(plugin_id: &str, prefix: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.sources.{prefix}.label"), raw)
}

pub(crate) fn plugin_source_placeholder(plugin_id: &str, prefix: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.sources.{prefix}.placeholder"), raw)
}

pub(crate) fn plugin_command_description(plugin_id: &str, command_name: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.commands.{command_name}.description"), raw)
}

pub(crate) fn plugin_action_label(plugin_id: &str, action_id: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.actions.{action_id}.label"), raw)
}

pub(crate) fn plugin_recognizer_name(plugin_id: &str, recognizer_id: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.recognizers.{recognizer_id}.name"), raw)
}

pub(crate) fn plugin_config_label(plugin_id: &str, field_key: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.config.{field_key}.label"), raw)
}

pub(crate) fn plugin_config_description(plugin_id: &str, field_key: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.config.{field_key}.description"), raw)
}

pub(crate) fn plugin_config_option_name(plugin_id: &str, field_key: &str, value: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.config.{field_key}.options.{value}.name"), raw)
}

pub(crate) fn plugin_config_option_about(plugin_id: &str, field_key: &str, value: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.config.{field_key}.options.{value}.about"), raw)
}

pub(crate) fn plugin_secret_label(plugin_id: &str, key: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.secrets.{key}.label"), raw)
}

pub(crate) fn plugin_secret_description(plugin_id: &str, key: &str, raw: &str) -> SharedString {
    lookup_matching(&format!("plugins.{plugin_id}.secrets.{key}.description"), raw)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::Value;

    use super::*;
    use crate::i18n::{AppLanguage, bundled};

    fn assert_en_key(en: &std::collections::HashMap<String, String>, key: &str, expected: &str) {
        assert_eq!(
            en.get(key).map(String::as_str),
            Some(expected),
            "locales/en.json must contain exact bundled English text for `{key}`"
        );
    }

    #[test]
    fn every_bundled_plugin_manifest_has_complete_i18n_coverage() {
        let en = en_catalog();
        let dict = bundled();
        let plugins_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins");
        let mut count = 0;

        for entry in std::fs::read_dir(&plugins_dir).expect("read plugins/").flatten() {
            let manifest_path = entry.path().join("icebow-plugin.json");
            if !manifest_path.is_file() {
                continue;
            }
            count += 1;
            let raw = std::fs::read_to_string(&manifest_path).expect("read manifest");
            let doc: Value = serde_json::from_str(&raw).expect("parse manifest JSON");
            let id = doc["id"].as_str().expect("plugin id");

            if let Some(name) = doc["name"].as_str().filter(|s| !s.is_empty()) {
                assert_en_key(en, &format!("plugins.{id}.name"), name);
            }
            if let Some(desc) = doc["description"].as_str().filter(|s| !s.is_empty()) {
                let desc_key = format!("plugins.{id}.description");
                assert_en_key(en, &desc_key, desc);
                for lang in
                    AppLanguage::ALL.iter().copied().filter(|l| !matches!(l, AppLanguage::System | AppLanguage::En))
                {
                    let translated = dict.translate(lang.key(), &desc_key, &[]);
                    assert_ne!(
                        translated,
                        desc,
                        "{} description for plugin `{id}` must be translated (not English)",
                        lang.key()
                    );
                }
            }
            if let Some(canvases) = doc["canvases"].as_array() {
                for canvas in canvases {
                    let cid = canvas["id"].as_str().expect("canvas id");
                    assert_en_key(en, &format!("plugins.{id}.canvases.{cid}.slug"), cid);
                    if let Some(title) = canvas["title"].as_str().filter(|s| !s.is_empty()) {
                        assert_en_key(en, &format!("plugins.{id}.canvases.{cid}.title"), title);
                    }
                }
            }
            if let Some(dock) = doc["dock"].as_array() {
                for item in dock {
                    let did = item["id"].as_str().expect("dock id");
                    if let Some(lbl) = item["label"].as_str().filter(|s| !s.is_empty()) {
                        assert_en_key(en, &format!("plugins.{id}.dock.{did}.label"), lbl);
                    }
                }
            }
            if let Some(sources) = doc["sources"].as_array() {
                for src in sources {
                    let prefix = src["prefix"].as_str().expect("source prefix");
                    if let Some(lbl) = src["label"].as_str().filter(|s| !s.is_empty()) {
                        assert_en_key(en, &format!("plugins.{id}.sources.{prefix}.label"), lbl);
                    }
                    if let Some(ph) = src["placeholder"].as_str().filter(|s| !s.is_empty()) {
                        assert_en_key(en, &format!("plugins.{id}.sources.{prefix}.placeholder"), ph);
                    }
                }
            }
            if let Some(commands) = doc["commands"].as_array() {
                for cmd in commands {
                    let cname = cmd["name"].as_str().expect("command name");
                    if let Some(desc) = cmd["description"].as_str().filter(|s| !s.is_empty()) {
                        assert_en_key(en, &format!("plugins.{id}.commands.{cname}.description"), desc);
                    }
                }
            }
            for recognizer in doc["recognizers"].as_array().into_iter().flatten() {
                let rid = recognizer["id"].as_str().expect("recognizer id");
                let name = recognizer["name"].as_str().expect("recognizer name");
                assert_en_key(en, &format!("plugins.{id}.recognizers.{rid}.name"), name);
            }
            for secret in doc["secrets"].as_array().into_iter().flatten() {
                let key = secret["key"].as_str().expect("secret key");
                assert_en_key(en, &format!("plugins.{id}.secrets.{key}.label"), secret["label"].as_str().unwrap());
                let about = secret["description"].as_str().unwrap();
                assert_en_key(en, &format!("plugins.{id}.secrets.{key}.description"), about);
            }
            if let Some(config) = doc["config"].as_array() {
                for field in config {
                    let fkey = field["key"].as_str().expect("config key");
                    if let Some(lbl) = field["label"].as_str().filter(|s| !s.is_empty()) {
                        assert_en_key(en, &format!("plugins.{id}.config.{fkey}.label"), lbl);
                    }
                    if let Some(desc) = field["description"].as_str().filter(|s| !s.is_empty()) {
                        assert_en_key(en, &format!("plugins.{id}.config.{fkey}.description"), desc);
                    }
                    if let Some(options) = field["options"].as_array() {
                        for opt in options {
                            let val = opt["value"].as_str().expect("option value");
                            if let Some(oname) = opt["name"].as_str().filter(|s| !s.is_empty()) {
                                assert_en_key(en, &format!("plugins.{id}.config.{fkey}.options.{val}.name"), oname);
                            }
                            if let Some(about) = opt["about"].as_str().filter(|s| !s.is_empty()) {
                                assert_en_key(en, &format!("plugins.{id}.config.{fkey}.options.{val}.about"), about);
                            }
                        }
                    }
                }
            }
        }
        assert!(count >= 10, "expected bundled plugins in plugins/, found {count}");
    }

    #[test]
    fn plugin_helpers_preserve_custom_and_locally_edited_text_and_switch_locales_live() {
        use nsh_core::prelude::*;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::i18n::{AppLanguage, translations};

        assert_eq!(plugin_name("my-custom", "My Custom Plugin").as_str(), "My Custom Plugin");
        assert_eq!(plugin_name("linear", "My Edited Linear Name").as_str(), "My Edited Linear Name");
        assert_eq!(plugin_canvas_slug("my-custom", "board").as_str(), "board");

        #[component]
        fn PluginI18nBench() -> impl IntoElement {
            let body = || {
                view()
                    .flex_1()
                    .p_4()
                    .gap_2()
                    .child(text(move || plugin_name("linear", "Linear Issues & Triage")))
                    .child(text(move || {
                        plugin_description(
                            "preview-tunnel",
                            "Opens local dev servers over HTTPS, privately to your tailnet (Tailscale Serve) or publicly (Cloudflare Quick Tunnel or Tailscale Funnel), with a live control panel at the side.",
                        )
                    }))
                    .child(text(move || plugin_canvas_slug("linear", "board")))
                    .child(
                        nsh_base::button()
                            .accessibility_label("to-zh-hans")
                            .on_press(|| set_locale(AppLanguage::ZhHans.locale()))
                            .child(text("to-zh-hans")),
                    )
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut config = EngineConfig::new(Root::of::<PluginI18nBench>().translations(translations()));
        config.environment.os = nsh_core::platform::Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(640.0), Points(480.0));
        let mut app = Headless::start(config).expect("start plugin i18n bench");

        app.wait_for("Linear Issues & Triage").expect("English plugin name");
        app.wait_for("board").expect("English canvas slug");

        app.press("label:to-zh-hans >> nth=0").expect("switch to zh-Hans");
        app.wait_for("Linear 议题与分拣").expect("zh-Hans plugin name");
        app.wait_for("看板").expect("zh-Hans canvas slug");
    }
}
