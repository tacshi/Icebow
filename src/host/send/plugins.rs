//! In-place plugin action, draft-command, and canvas lookups on [`Host`].

use super::*;

impl Host {
    pub(crate) fn open_plugin_canvas(&self, scope: icebow_proto::CanvasScope, plugin: String, slug: String) {
        self.queue_canvas_open(CanvasKey::new(scope, plugin, slug), true);
    }

    /// Enabled plugin actions declared for `target` on this host, preserving plugin order.
    pub(crate) fn plugin_actions(
        &self,
        target: icebow_proto::PluginActionTarget,
    ) -> Vec<icebow_proto::PluginActionSpec> {
        self.settings.with(|s| {
            let Some(st) = s.as_ref() else { return Vec::new() };
            st.plugins
                .iter()
                .filter(|p| p.enabled)
                .flat_map(|p| p.actions.iter())
                .filter(|action| action.on.contains(&target))
                .cloned()
                .collect()
        })
    }

    /// Whether any enabled plugin on this host declares an action for `target`.
    pub(crate) fn has_plugin_actions(&self, target: icebow_proto::PluginActionTarget) -> bool {
        self.settings.with(|s| {
            s.as_ref().is_some_and(|st| {
                st.plugins
                    .iter()
                    .filter(|p| p.enabled)
                    .flat_map(|p| p.actions.iter())
                    .any(|action| action.on.contains(&target))
            })
        })
    }

    /// Looks up one enabled plugin action by `(plugin_id, action_id)` for `target` without cloning
    /// unrelated plugin summaries.
    pub(crate) fn plugin_action(
        &self,
        target: icebow_proto::PluginActionTarget,
        plugin_id: &str,
        action_id: &str,
    ) -> Option<icebow_proto::PluginActionSpec> {
        self.settings.with(|s| {
            s.as_ref()?
                .plugins
                .iter()
                .find(|p| p.enabled && p.id == plugin_id)?
                .actions
                .iter()
                .find(|action| action.id == action_id && action.on.contains(&target))
                .cloned()
        })
    }

    /// Enabled plugin `/spell` command matching `name` that gives a draft instead of sending directly.
    pub(crate) fn draft_command(&self, name: &str) -> Option<icebow_proto::PluginCommandSpec> {
        self.settings.with(|s| {
            s.as_ref()?
                .plugins
                .iter()
                .filter(|p| p.enabled)
                .flat_map(|p| p.commands.iter())
                .find(|cmd| cmd.name.eq_ignore_ascii_case(name) && cmd.gives.is_draft())
                .cloned()
        })
    }
}
