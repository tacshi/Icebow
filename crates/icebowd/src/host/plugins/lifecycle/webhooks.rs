//! PluginManager webhook lifecycle: key initialization, sync recording, inbox rotation,
//! removal cleanup, connection reconciliation, summary assembly, and subprocess delivery.

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{
    PluginSummary, PluginWebhookStatus, PluginWebhookSummary, WebhookInboxSecretEntry, valid_plugin_id,
};

use super::sync;
use crate::host::{
    plugins::{
        PluginManager, PluginSlot,
        manifest::{PluginRecord, StoredSecretSync},
        runtime::webhooks::{
            DeliverOutcome, KeyState, WEBHOOK_CALL_TIMEOUT, crypto::InboxKeys, store::QueuedWebhook,
            verify::build_webhook_params,
        },
    },
    shared::Change,
};

impl PluginManager {
    pub(in crate::host::plugins) fn start_webhooks(self: &Arc<Self>) {
        let weak_deliver = Arc::downgrade(self);
        let weak_recover = Arc::downgrade(self);
        self.webhooks.start_loop(
            move |item| {
                let maybe_mgr = weak_deliver.upgrade();
                Box::pin(async move {
                    let Some(mgr) = maybe_mgr else { return DeliverOutcome::Paused };
                    mgr.deliver_webhook_once(item).await
                })
            },
            move |pid| {
                if let Some(mgr) = weak_recover.upgrade()
                    && let Ok(slot) = mgr.get_slot(pid)
                {
                    mgr.reconcile_slot_webhooks(&slot, None);
                    mgr.shared.tell(Change::Settings);
                }
            },
        );
        let all_slots: Vec<Arc<PluginSlot>> =
            self.slots.read().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        for slot in &all_slots {
            self.sync_plugin_webhook(slot);
        }
    }

    pub(in crate::host::plugins) fn webhook_summary_parts(
        &self,
        slot: &PluginSlot,
        record: Option<&PluginRecord>,
    ) -> (Vec<PluginWebhookSummary>, Option<PluginWebhookStatus>, u64) {
        let id = &slot.manifest.id;
        let runs_here = !self.runs_schedules_elsewhere(id);
        let waiting_for_synced = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.desired(id)
                .filter(|d| !d.deleted)
                .and_then(|d| d.webhook_inbox.as_ref())
                .is_some_and(|w| w.configured && w.secret_version > 0)
        };
        let (webhooks, webhook_status, has_keys) =
            self.webhooks.summary_bundle(id, &slot.manifest.webhooks, slot.enabled, runs_here, waiting_for_synced);
        let webhook_inbox_version = if has_keys {
            record.and_then(|r| r.webhook_inbox.as_ref()).map_or(1, |w| w.local_secret_version.max(1))
        } else {
            0
        };
        (webhooks, webhook_status, webhook_inbox_version)
    }

    pub(in crate::host::plugins) async fn cleanup_removed_webhooks(&self, id: &str) {
        let old_webhook_keys = self.webhooks.load_keys(id);
        self.webhooks.forget_plugin(id);
        if let Some(old_keys) = old_webhook_keys {
            self.webhooks.delete_remote_inbox(&old_keys).await;
        }
    }

    pub(in crate::host::plugins) fn reconcile_slot_webhooks(&self, fresh: &PluginSlot, prev: Option<&PluginSlot>) {
        let id = &fresh.manifest.id;
        if fresh.manifest.webhooks.is_empty() {
            let old_keys =
                if prev.is_some_and(|p| !p.manifest.webhooks.is_empty()) { self.webhooks.load_keys(id) } else { None };
            self.webhooks.stop_connection(id);
            if let Some(old_keys) = old_keys {
                self.webhooks.forget_plugin(id);
                self.give_up_inbox(old_keys);
            }
            return;
        }
        let wait_for_synced = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.desired(id)
                .filter(|d| !d.deleted)
                .and_then(|d| d.webhook_inbox.as_ref())
                .is_some_and(|w| w.configured && w.secret_version > 0)
        };
        match self.webhooks.ensure_keys(id, &fresh.manifest.webhooks, wait_for_synced) {
            Ok((KeyState::Present(_), true)) => {
                let source = self.resolved_source(fresh);
                let own_host_id = self.own_host_id();
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if sync::is_sync_owned(&source, st.record(id)) {
                    Self::record_local_webhook_inbox_in(
                        &mut st,
                        &fresh.manifest,
                        &source,
                        &fresh.dir,
                        own_host_id.as_deref(),
                        fresh.enabled,
                        true,
                    );
                    let _ = st.save(&self.plugins_root);
                }
            }
            Ok(_) => {}
            Err(why) => {
                crate::host_log!("could not prepare webhook keys for plugin `{id}`: {why:#}");
            }
        }
        self.sync_plugin_webhook(fresh);
        if fresh.enabled {
            self.webhooks.resume_plugin_delivery(id);
        }
    }

    fn give_up_inbox(&self, keys: InboxKeys) {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let webhooks = self.webhooks.clone();
            rt.spawn(async move { webhooks.delete_remote_inbox(&keys).await });
        }
    }

    /// Replaces a plugin's webhook inbox keys and tokens, deletes the old inbox on the relay,
    /// syncs the new version to paired computers, and reconnects if this host owns the plugin.
    pub(crate) async fn replace_webhook(&self, id: &str) -> Result<PluginSummary> {
        let id = id.trim();
        if !valid_plugin_id(id) {
            bail!("Invalid plugin id `{id}`.");
        }
        let lock = self.lifecycle_lock(id);
        let _guard = lock.lock().await;

        let slot = self.get_slot(id)?;
        if slot.manifest.webhooks.is_empty() {
            bail!("Plugin `{}` does not declare any webhooks.", slot.manifest.id);
        }
        let _ = self.webhooks.rotate_keys(&slot.manifest.id, &slot.manifest.webhooks).await?;
        let source = self.resolved_source(&slot);
        let own_host_id = self.own_host_id();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if sync::is_sync_owned(&source, st.record(&slot.manifest.id)) {
                Self::record_local_webhook_inbox_in(
                    &mut st,
                    &slot.manifest,
                    &source,
                    &slot.dir,
                    own_host_id.as_deref(),
                    slot.enabled,
                    true,
                );
                let _ = st.save(&self.plugins_root);
            }
        }
        self.sync_plugin_webhook(&slot);
        self.shared.tell(Change::Settings);
        Ok(self.slot_summary(&slot))
    }

    pub(crate) fn on_proxy_changed(&self) {
        self.webhooks.on_proxy_changed();
    }

    /// Exports requested plugin webhook inbox keys/tokens from this host's vault for in-memory
    /// relay over encrypted `icebow/2`.
    pub(crate) fn export_webhook_inboxes(&self, plugins: &[String]) -> Vec<WebhookInboxSecretEntry> {
        let mut out = Vec::new();
        for raw_id in plugins {
            let plugin = raw_id.trim();
            if !valid_plugin_id(plugin) {
                continue;
            }
            let Ok(slot) = self.get_slot(plugin) else { continue };
            if slot.manifest.webhooks.is_empty() {
                continue;
            }
            let version = self
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .record(plugin)
                .and_then(|r| r.webhook_inbox.as_ref())
                .filter(|w| w.configured && w.local_secret_version > 0)
                .map(|w| w.local_secret_version);
            let Some(secret_version) = version else { continue };
            let Some(keys) = self.webhooks.load_keys(plugin) else { continue };
            let Ok(value) = keys.to_json() else { continue };
            out.push(WebhookInboxSecretEntry { plugin: plugin.to_owned(), secret_version, value });
        }
        out
    }

    /// Imports plugin webhook inbox keys/tokens relayed from a paired host after validating synced
    /// metadata and secret version, then reconciles the local inbox and relay connection.
    pub(crate) fn import_webhook_inboxes(&self, entries: &[WebhookInboxSecretEntry]) -> Result<bool> {
        let mut imported = false;
        for entry in entries {
            let plugin = entry.plugin.trim();
            if !valid_plugin_id(plugin) || entry.secret_version == 0 || entry.value.is_empty() {
                continue;
            }
            let Ok(slot) = self.get_slot(plugin) else { continue };
            if slot.manifest.webhooks.is_empty() {
                continue;
            }
            let Ok(keys) = InboxKeys::parse_json(&entry.value) else {
                continue;
            };
            let allowed = {
                let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                let desired_ok = st
                    .desired(plugin)
                    .filter(|p| !p.deleted)
                    .and_then(|p| p.webhook_inbox.as_ref())
                    .is_some_and(|wm| wm.configured && wm.secret_version == entry.secret_version);
                let local_v =
                    st.record(plugin).and_then(|r| r.webhook_inbox.as_ref()).map_or(0, |w| w.local_secret_version);
                let missing_locally = !matches!(self.webhooks.key_state(plugin), KeyState::Present(_));
                desired_ok && (entry.secret_version > local_v || missing_locally)
            };
            if !allowed {
                continue;
            }
            let replaced = self.webhooks.load_keys(plugin);
            self.webhooks.save_keys(plugin, &keys)?;
            {
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                let desired_ts =
                    st.desired(plugin).and_then(|p| p.webhook_inbox.as_ref()).map_or(0, |wm| wm.updated_ms);
                let rec = st.record_mut(plugin);
                let meta = rec.webhook_inbox.get_or_insert_with(StoredSecretSync::default);
                meta.updated_ms = meta.updated_ms.max(desired_ts);
                meta.configured = true;
                meta.secret_version = entry.secret_version;
                meta.local_secret_version = entry.secret_version;
                let _ = st.save(&self.plugins_root);
            }
            self.reconcile_slot_webhooks(&slot, None);
            // This computer may have opened the old one again since it was deleted.
            if let Some(old) = replaced.filter(|old| old.inbox_id().ok() != keys.inbox_id().ok()) {
                self.give_up_inbox(old);
            }
            imported = true;
        }
        Ok(imported)
    }

    pub(in crate::host::plugins) async fn deliver_webhook_once(&self, item: QueuedWebhook) -> DeliverOutcome {
        let Ok(slot) = self.get_slot(&item.plugin) else {
            return DeliverOutcome::Done;
        };
        if !slot.enabled || slot.decommissioned.load(Ordering::SeqCst) || slot.waits_for_node() {
            return DeliverOutcome::Paused;
        }
        if !slot.manifest.webhooks.iter().any(|w| w.id == item.webhook_id) {
            return DeliverOutcome::Done;
        }
        // Defer while the plugin's circuit breaker is resting instead of burning delivery tries.
        if let Some(rem) = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).breaker_remaining() {
            return DeliverOutcome::DeferFor(rem);
        }
        let params =
            build_webhook_params(&item.webhook_id, &item.delivery_id, &item.headers, &item.body, item.received_ms);
        match slot
            .call_subprocess_if_breaker_allows(
                &self.icebow_home,
                &self.bridge,
                &self.triggers,
                "plugin.webhook",
                params,
                WEBHOOK_CALL_TIMEOUT,
            )
            .await
        {
            None => {
                let rem = slot
                    .scope
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .breaker_remaining()
                    .unwrap_or(Duration::from_secs(1));
                DeliverOutcome::DeferFor(rem)
            }
            Some(Ok(_)) => DeliverOutcome::Done,
            Some(Err(why)) => {
                crate::host_log!("webhook {}/{}: delivery failed: {why:#}", item.plugin, item.webhook_id);
                DeliverOutcome::Retry
            }
        }
    }
}
