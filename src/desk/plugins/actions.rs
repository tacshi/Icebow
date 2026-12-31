//! Runs plugin Actions (`plugins.action`) and draft-giving `/spell` commands (`plugins.command`)
//! over `Host::asker()` and routes answers (`{}`, `say`, `draft`, `open_canvas`, error) cleanly.

use std::time::Duration;

use icebow_proto::{
    Call, CanvasScope, PluginActionAnswer, PluginActionItem, PluginActionSpec, PluginCommandAnswer, PluginCommandSpec,
};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    drafts::{DraftPlace, Drafts},
    host::Host,
    i18n::{plugin_action_label, tr},
    stage::SurfaceId,
    ui::{Icon, PluginActionChoice, PluginActionDoneFn, PluginActionOutcome},
};

/// Slightly above the host's 15 s plugin timeout so the host's own error reaches the app.
const PLUGIN_CALL_TIMEOUT: Duration = Duration::from_secs(16);

async fn ask_host(host: Host, call: Call) -> Result<serde_json::Value, String> {
    #[cfg(test)]
    if let Some(fut) = test_host_calls::try_answer(call.clone()) {
        return fut.await;
    }
    host.asker().answer(call, PLUGIN_CALL_TIMEOUT).await
}

pub(crate) fn action_key(plugin: &str, id: &str) -> SharedString {
    SharedString::from(format!("{plugin}:{id}"))
}

/// Converts enabled plugin actions for `target` on `host` into menu choices with localized labels
/// and icons.
pub(crate) fn choices_for(host: Host, target: icebow_proto::PluginActionTarget) -> Vec<PluginActionChoice> {
    host.plugin_actions(target)
        .into_iter()
        .map(|spec| PluginActionChoice {
            key: action_key(&spec.plugin, &spec.id),
            label: plugin_action_label(&spec.plugin, &spec.id, &spec.label),
            icon: Icon::of_plugin(spec.icon),
            symbol: Icon::dock_symbol(spec.icon),
        })
        .collect()
}

/// Looks up the chosen `key` (`"<plugin>:<action_id>"`) for `target` on `host` and executes it.
pub(crate) fn run_by_key(
    desk: Desk,
    host: Host,
    target: icebow_proto::PluginActionTarget,
    key: &str,
    item: PluginActionItem,
    on_done: Option<PluginActionDoneFn>,
) {
    let Some((plugin_id, action_id)) = key.split_once(':') else {
        if let Some(done) = on_done {
            done(PluginActionOutcome::Failed);
        }
        return;
    };
    let spec = untracked(|| host.plugin_action(target, plugin_id, action_id));
    let Some(spec) = spec else {
        if let Some(done) = on_done {
            done(PluginActionOutcome::Failed);
        }
        return;
    };
    run_plugin_action(desk, host, spec, item, on_done);
}

/// Parses a leading `/<command> [args]` from composer text.
pub(crate) fn parse_leading_spell(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let cmd = &rest[..end];
    if !icebow_proto::valid_plugin_tool_name(cmd) {
        return None;
    }
    Some((cmd, rest[end..].trim()))
}

/// Runs one plugin action on `host` and handles its answer (`{}`, `say`, `draft`, `open_canvas`,
/// or error), notifying `on_done` once with the [`PluginActionOutcome`].
pub(crate) fn run_plugin_action(
    desk: Desk,
    host: Host,
    spec: PluginActionSpec,
    item: PluginActionItem,
    on_done: Option<PluginActionDoneFn>,
) {
    let target_line = match item.session() {
        Some(session) => (host.place().home().clone(), Some(session.clone())),
        None => untracked(|| host.line_of()),
    };
    let expected_before = untracked(|| desk.drafts().draft_text_for(&target_line));
    let label = plugin_action_label(&spec.plugin, &spec.id, &spec.label);
    let plugin_id = spec.plugin.clone();
    let action_id = spec.id.clone();

    spawn(async move {
        let outcome = ask_host(host, Call::PluginAction { plugin: plugin_id.clone(), action: action_id, item }).await;
        let result = match outcome {
            Err(why) => {
                host.say(why);
                PluginActionOutcome::Failed
            }
            Ok(raw) => match serde_json::from_value::<PluginActionAnswer>(raw) {
                Err(_) => {
                    host.say(tr("app.plugins_actions.unexpected_answer"));
                    PluginActionOutcome::Failed
                }
                Ok(ans) => {
                    if let Some(say) = ans.say.filter(|s| !s.trim().is_empty()) {
                        host.say(say);
                        PluginActionOutcome::Done
                    } else if let Some(draft) = ans.draft {
                        let placed = desk.drafts().receive_plugin_draft(
                            &target_line,
                            draft,
                            DraftPlace::Append,
                            label,
                            &expected_before,
                        );
                        if placed && untracked(|| desk.current().line_of()) == target_line {
                            desk.stage().reveal_main_composer();
                        }
                        PluginActionOutcome::Drafted
                    } else if let Some(slug) = ans.open_canvas.filter(|s| !s.trim().is_empty()) {
                        let scope = ans.open_canvas_scope.unwrap_or(CanvasScope::Host);
                        host.open_plugin_canvas(scope.clone(), plugin_id.clone(), slug.clone());
                        desk.stage().open(SurfaceId::canvas_scoped(&scope, &plugin_id, &slug));
                        PluginActionOutcome::Done
                    } else {
                        PluginActionOutcome::Ticked
                    }
                }
            },
        };
        if let Some(done) = on_done {
            done(result);
        }
    });
}

/// Runs a `"gives": "draft"` plugin `/spell` on `host` and puts the returned text into the message
/// box of the session it was asked from (or offers it as a tappable line if the person typed meanwhile).
pub(crate) fn run_draft_command(
    drafts: Drafts,
    host: Host,
    spec: PluginCommandSpec,
    args: String,
    original_text: String,
) {
    let target_line = untracked(|| host.line_of());
    let label = SharedString::from(format!("/{}", spec.name));
    let wait_id = drafts.begin_waiting(&target_line, label.clone(), original_text.clone());

    spawn(async move {
        let outcome = ask_host(
            host,
            Call::PluginCommand { plugin: Some(spec.plugin), command: spec.name, args, session: target_line.1.clone() },
        )
        .await;
        drafts.end_waiting(&target_line, wait_id);
        match outcome {
            Err(why) => host.say(why),
            Ok(raw) => match serde_json::from_value::<PluginCommandAnswer>(raw) {
                Ok(ans) => {
                    if let Some(draft) = ans.draft.or(ans.prompt) {
                        drafts.receive_plugin_draft(&target_line, draft, DraftPlace::Replace, label, &original_text);
                    } else {
                        host.say(tr("app.plugins_actions.unexpected_answer"));
                    }
                }
                Err(_) => host.say(tr("app.plugins_actions.unexpected_answer")),
            },
        }
    });
}

#[cfg(test)]
pub(crate) mod test_host_calls {
    use std::{cell::RefCell, future::Future, pin::Pin};

    use icebow_proto::Call;

    pub(crate) type AnswerFuture = Pin<Box<dyn Future<Output = Result<serde_json::Value, String>>>>;
    pub(crate) type Responder = Box<dyn FnMut(Call) -> AnswerFuture>;

    thread_local! {
        static RESPONDER: RefCell<Option<Responder>> = const { RefCell::new(None) };
    }

    /// Installs a thread-local responder for `ask_host` calls; cleared when the guard drops.
    pub(crate) struct ResponderGuard;

    impl Drop for ResponderGuard {
        fn drop(&mut self) {
            RESPONDER.with(|slot| slot.borrow_mut().take());
        }
    }

    pub(crate) fn install(f: impl FnMut(Call) -> AnswerFuture + 'static) -> ResponderGuard {
        RESPONDER.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(f));
        });
        ResponderGuard
    }

    pub(super) fn try_answer(call: Call) -> Option<AnswerFuture> {
        RESPONDER.with(|slot| slot.borrow_mut().as_mut().map(|f| f(call)))
    }
}
