//! Settings → Instructions: what agents are told on every computer, and the person's own words for
//! all of them, one agent or one model.

use std::collections::BTreeMap;

use icebow_proto::{AGENT_CUSTOM, OptionKind};
use nsh_core::prelude::*;

use super::workspace::{Open, called, offline_sync_note};
use crate::{
    desk::Desk,
    i18n::{Tr, tr, tr_args, tr_string},
    ui::{
        Icon, NavFocusable, Pick, PickStyle, draft_differs, glides, group_of, grouped, habits, kept_words_with, note,
        off_card, pick, preview_box, setting, soft_toggle_button, spaced, workings,
    },
};

/// Settings → Instructions: unified across paired computers, with the pieces the person may turn
/// off or reword from any device; their own words, synced everywhere and followed by each
/// computer's AGENTS.md; and how Icebow works, which stays in Icebow's words.
pub(super) fn instructions(desk: Desk, _open: Open) -> impl IntoElement {
    desk.look_all_settings();
    let pieces = move || desk.synced_instructions();
    let kind =
        move |changeable: bool| move || pieces().into_iter().filter(|piece| piece.changeable == changeable).collect();
    let keep = move |id: &str, words: String| desk.set_synced_instruction_words(id, words);
    let switch = move |id: &str, off: bool| desk.set_synced_instruction_off(id, off);
    let delete = move |id: &str| desk.set_synced_instruction_deleted(id, true);
    let restore = move |id: &str| desk.set_synced_instruction_deleted(id, false);
    let says = move || {
        let words: usize = pieces()
            .iter()
            .filter(|piece| !piece.off && !piece.deleted)
            .map(|piece| piece.yours.as_ref().unwrap_or(&piece.icebows).split_whitespace().count())
            .sum();
        tr_args("settings.instructions.summary", &[("words", &words)])
    };
    let unheard = move || {
        let host = desk.current();
        let host_name = called(host);
        match host.settings() {
            None => tr_args("settings.instructions.asking", &[("host", &host_name)]),
            Some(_) => tr_args("settings.instructions.too_old", &[("host", &host_name)]),
        }
    };
    let heard = move || !pieces().is_empty();
    let file = move || {
        if desk.several() {
            return tr("settings.instructions.file_multi");
        }
        let home = desk.current().settings().map(|settings| settings.home).unwrap_or_default();
        let sep = if home.contains('\\') { '\\' } else { '/' };
        let file = if home.is_empty() {
            tr("settings.instructions.agents_md_fallback").to_string()
        } else {
            format!("{home}{sep}AGENTS.md")
        };
        tr_args("settings.instructions.file_single", &[("file", &file)])
    };
    let all = move || {
        let own_words = own_words(desk);
        view()
            .child(group_of(Tr("settings.instructions.what_told"), habits(kind(true), keep, switch, delete, restore)))
            .child(group_of(
                Tr("settings.instructions.own_words"),
                spaced(view().style_when(grouped, |s| s.py_2()).gap_2().child(note(file)).child(own_words)),
            ))
            .child(group_of(Tr("settings.instructions.how_icebow_works"), workings(kind(false))))
    };
    view()
        .child(view().mb_6().gap_2().child(off_card(note(says))).child(offline_sync_note(desk)))
        .child(when(move || !heard(), move || off_card(note(unheard))))
        .child(when(heard, all))
}

fn choices(desk: Desk, provider: &str) -> Vec<Pick> {
    let mut names = BTreeMap::new();
    for settings in desk.hosts().into_iter().filter_map(|host| host.settings()) {
        let usual = settings.usual_agent();
        if provider.is_empty() {
            for agent in settings.agents.into_iter().filter(|a| a.found && !a.disabled) {
                let name = agent.called().to_owned();
                names.insert(agent.id, name);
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
        return desk.synced_own_words();
    }
    desk.shared_config()
        .scoped_words
        .get(provider)
        .and_then(|scope| scope.for_model(model))
        .map(|words| words.text.clone())
        .unwrap_or_default()
}

fn own_words(desk: Desk) -> View {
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
            parts.push(desk.synced_own_words());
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
                desk.set_synced_own_words(text);
            } else {
                desk.set_synced_words_for(&id, &model.get(), text);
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
