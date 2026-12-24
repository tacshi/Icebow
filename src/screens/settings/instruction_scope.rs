use std::collections::BTreeMap;

use icebow_proto::{AGENT_CUSTOM, OptionKind};
use nsh_core::prelude::*;

use super::{agents::usual_agent, sync};
use crate::{
    desk::Desk,
    i18n::{Tr, tr, tr_string},
    ui::{Pick, PickStyle, kept_words, note, pick, row_button, setting},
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
    for (id, models) in desk.shared_config().scoped_words {
        if provider.is_empty() && models.values().any(|w| !w.text.is_empty()) {
            names.entry(id.clone()).or_insert(id);
        } else if provider == id {
            for (model, words) in models {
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
        .and_then(|models| models.get(model))
        .map(|words| words.text.clone())
        .unwrap_or_default()
}

pub(super) fn editor(desk: Desk) -> View {
    let provider = signal(SharedString::default());
    let model = signal(SharedString::default());
    let draft = signal(None::<String>);
    let preview = signal(false);
    let saved = move || SharedString::from(words(desk, &provider.get(), &model.get()));
    let dirty = move || draft.with(|d| d.as_ref().is_some_and(|text| text.trim() != saved().trim()));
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
    let field = kept_words(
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
                    let entry = config
                        .scoped_words
                        .entry(id.to_string())
                        .or_default()
                        .entry(model.get().to_string())
                        .or_default();
                    entry.updated_ms = sync::bump_ms(entry.updated_ms);
                    entry.text = text;
                });
            }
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
    view()
        .gap_2()
        .child(setting(Tr("settings.instructions.provider"), SharedString::default(), providers, false))
        .child(models)
        .child(field)
        .child(when(
            move || !combined().is_empty(),
            move || {
                view()
                    .gap_2()
                    .child(
                        row_button(
                            move || {
                                if preview.get() {
                                    tr("settings.instructions.hide_preview")
                                } else {
                                    tr("settings.instructions.preview")
                                }
                            },
                            false,
                        )
                        .on_press(move || preview.set(!preview.get())),
                    )
                    .child(when(move || preview.get(), move || note(combined)))
            },
        ))
}
