use std::collections::BTreeMap;

use icebow_proto::{AGENT_CUSTOM, OptionKind};
use nsh_core::prelude::*;

use super::{agents::usual_agent, sync};
use crate::{
    desk::Desk,
    i18n::{Tr, tr, tr_string},
    ui::{
        Icon, NavFocusable, Pick, PickStyle, draft_differs, glides, kept_words_with, pick, preview_box, setting,
        soft_toggle_button,
    },
};

fn choices(desk: Desk, provider: &str) -> Vec<Pick> {
    let mut names = BTreeMap::new();
    for settings in desk.hosts().into_iter().filter_map(|host| host.settings()) {
        let usual = usual_agent(&settings);
        if provider.is_empty() {
            for agent in settings.agents.into_iter().filter(|a| a.found && !a.disabled) {
                names.insert(agent.id, agent.name);
            }
            if !settings.command.trim().is_empty() || usual == AGENT_CUSTOM {
                names.insert(AGENT_CUSTOM.to_owned(), tr_string("settings.agents.another_agent"));
            }
        } else {
            let mut options =
                settings.agents.into_iter().find(|a| a.id == provider).map(|a| a.options).unwrap_or_default();
            if usual == provider {
                options.extend(settings.options);
            }
            for option in options.into_iter().filter(|o| o.kind() == Some(OptionKind::Model)) {
                for item in option.choices {
                    names.insert(item.value, item.name);
                }
                for id in [option.current, option.chosen] {
                    names.entry(id.clone()).or_insert(id);
                }
            }
        }
    }
    for (id, scope) in desk.shared_config().scoped_words {
        if provider.is_empty()
            && (!scope.all_models.text.is_empty() || scope.models.values().any(|w| !w.text.is_empty()))
        {
            names.entry(id.clone()).or_insert(id);
        } else if provider == id {
            for (model, words) in scope.models {
                if !words.text.is_empty() {
                    names.entry(model.clone()).or_insert(model);
                }
            }
        }
    }
    let all = if provider.is_empty() {
        tr("settings.instructions.all_providers")
    } else {
        tr("settings.instructions.all_models")
    };
    names.remove("");
    let mut list = vec![Pick { key: SharedString::default(), name: all, about: SharedString::default() }];
    list.extend(names.into_iter().map(|(id, name)| Pick {
        name: if name.is_empty() { id.clone() } else { name }.into(),
        key: id.into(),
        about: SharedString::default(),
    }));
    list
}

fn words(desk: Desk, provider: &str, model: &str) -> String {
    if provider.is_empty() {
        return sync::synced_own_words(desk);
    }
    desk.shared_config()
        .scoped_words
        .get(provider)
        .and_then(|scope| scope.for_model(model))
        .map(|words| words.text.clone())
        .unwrap_or_default()
}

pub(super) fn editor(desk: Desk) -> View {
    let provider = signal(SharedString::default());
    let model = signal(SharedString::default());
    let draft = signal(None::<String>);
    let preview = signal(false);
    let saved = move || SharedString::from(words(desk, &provider.get(), &model.get()));
    let dirty = move || draft_differs(draft, saved);
    let providers = pick(
        PickStyle::Standard,
        || tr("settings.instructions.provider"),
        move || choices(desk, ""),
        move || provider.get(),
        dirty,
        move |id| {
            draft.set(None);
            model.set(SharedString::default());
            provider.set(id.clone());
        },
    );
    let models = when(
        move || !provider.get().is_empty(),
        move || {
            let menu = pick(
                PickStyle::Standard,
                || tr("settings.instructions.model"),
                move || choices(desk, &provider.get()),
                move || model.get(),
                dirty,
                move |id| {
                    draft.set(None);
                    model.set(id.clone());
                },
            );
            setting(Tr("settings.instructions.model"), SharedString::default(), menu, false)
        },
    );
    let combined = move || {
        let id = provider.get();
        let mut parts = Vec::new();
        if !id.is_empty() {
            parts.push(sync::synced_own_words(desk));
            if !model.get().is_empty() {
                parts.push(words(desk, &id, ""));
            }
        }
        parts.push(draft.get().unwrap_or_else(|| saved().to_string()));
        SharedString::from(parts.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"))
    };
    let toggle_preview = move || {
        glides();
        preview.set(!preview.get_untracked());
    };
    let preview_toggle = when(
        move || !combined().is_empty(),
        move || {
            soft_toggle_button(
                move || if preview.get() { Icon::EyeOff } else { Icon::Eye },
                move || {
                    if preview.get() {
                        tr("settings.instructions.hide_preview")
                    } else {
                        tr("settings.instructions.preview")
                    }
                },
                move || preview.get(),
            )
            .on_press(toggle_preview)
            .nav_focus_in_scope(2, 135, false, move || {
                toggle_preview();
                true
            })
        },
    );
    let field = kept_words_with(
        draft,
        tr("app.settings_workspace.your_own_words"),
        saved,
        SharedString::default,
        move || {
            if provider.get().is_empty() {
                tr_string("settings.instructions.own_words_placeholder")
            } else {
                tr_string("settings.instructions.additional")
            }
        },
        move |text| {
            let id = provider.get();
            if id.is_empty() {
                sync::set_synced_own_words(desk, text);
            } else {
                desk.update_shared_config(|config| {
                    let entry = config.scoped_words.entry(id.to_string()).or_default().for_model_mut(&model.get());
                    entry.updated_ms = sync::bump_ms(entry.updated_ms);
                    entry.text = text;
                });
            }
        },
        preview_toggle,
    );
    view()
        .gap_2()
        .child(setting(Tr("settings.instructions.provider"), SharedString::default(), providers, false))
        .child(models)
        .child(field)
        .child(when(move || preview.get() && !combined().is_empty(), move || preview_box(combined)))
}
