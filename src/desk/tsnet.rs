//! Client-side ownership of built-in Tailscale (`alton-tsnet` sidecar in desktop `LocalHost::Off`
//! mode, or in-process `libalton_tsnet.{a,so}` on iOS/Android), with clean runtime handoff on
//! desktop `set_local_host(true/false)` and foreground recovery on mobile `Lifecycle::Active`.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use alton_proto::{EmbeddedTailscaleState, EmbeddedTailscaleStatus, TailscaleLoginRequest};
use nsh_core::{platform::Lifecycle, prelude::*};

#[derive(Clone, Copy)]
pub(crate) struct ClientTsnet {
    home: Stored<PathBuf>,
    supervisor: Stored<Arc<alton_link::TsnetSupervisor>>,
    status: Signal<EmbeddedTailscaleStatus>,
    client_owned: Stored<Arc<AtomicBool>>,
    op_gen: Stored<Arc<AtomicU64>>,
}

impl ClientTsnet {
    pub(crate) fn start(home: PathBuf, local_host_on: bool) -> Self {
        let supervisor = alton_link::new_tsnet_supervisor(home.clone());
        let saved_cfg = alton_link::load_tsnet_config(&home);
        supervisor.seed_config(saved_cfg.clone());
        let initial = supervisor.status();
        let client_owned = Arc::new(AtomicBool::new(!local_host_on));
        let op_gen = Arc::new(AtomicU64::new(1));
        let resuming = Arc::new(AtomicBool::new(false));
        let this = Self {
            home: stored(home.clone()),
            supervisor: stored(supervisor.clone()),
            status: signal(initial),
            client_owned: stored(client_owned),
            op_gen: stored(op_gen),
        };

        // Single writer to `status`: consumes updates on `alton_link`'s long-lived Tokio runtime.
        let status_sig = this.status;
        let mut rx = supervisor.watch_status();
        drop(spawn(async move {
            loop {
                let changed = crate::host::off_thread(move || {
                    let mut rx = rx;
                    let ok = alton_link::block_on_link(rx.changed()).is_ok();
                    let next = rx.borrow_and_update().clone();
                    ok.then_some((rx, next))
                })
                .await;
                let Some((next_rx, next_status)) = changed.flatten() else {
                    break;
                };
                rx = next_rx;
                status_sig.set(next_status);
            }
        }));

        if !local_host_on && saved_cfg.enabled && alton_link::is_tsnet_available() {
            this.launch_client(saved_cfg, None, false);
        }

        // On iOS/Android, OS suspension freezes in-process sockets; nudge `tsnet` when returning
        // to the foreground so tunnels recover promptly without requiring the Tailscale app.
        if cfg!(any(target_os = "ios", target_os = "android")) {
            let was_away = stored(false);
            let sup_for_resume = supervisor;
            effect(move || match lifecycle() {
                Lifecycle::Background | Lifecycle::Inactive => {
                    was_away.replace(true);
                }
                Lifecycle::Active => {
                    if was_away.with(|away| *away) {
                        was_away.replace(false);
                        let st = untracked(|| status_sig.get());
                        let should_nudge = st.enabled
                            && matches!(
                                st.state,
                                EmbeddedTailscaleState::Running
                                    | EmbeddedTailscaleState::NeedsLogin
                                    | EmbeddedTailscaleState::NeedsMachineAuth
                            );
                        if should_nudge && !resuming.swap(true, Ordering::AcqRel) {
                            let sup = sup_for_resume.clone();
                            let flag = resuming.clone();
                            alton_link::spawn_on_link(async move {
                                sup.network_change().await;
                                flag.store(false, Ordering::Release);
                            });
                        }
                    }
                }
            });
        }

        this
    }

    pub(crate) fn status(self) -> EmbeddedTailscaleStatus {
        self.status.get()
    }

    pub(crate) fn sync_allowed_targets(self) {
        if cfg!(any(target_os = "ios", target_os = "android")) {
            return;
        }
        let owned = self.client_owned.get();
        if !owned.load(Ordering::Acquire) {
            return;
        }
        let home = self.home.get();
        let supervisor = self.supervisor.get();
        alton_link::spawn_on_link(async move {
            let targets = collect_client_tsnet_targets(&home);
            supervisor.set_allowed_targets(targets).await;
        });
    }

    fn launch_client(self, cfg: alton_link::TsnetConfig, auth_key: Option<String>, retry_lock: bool) {
        let supervisor = self.supervisor.get();
        let home = self.home.get();
        let owned = self.client_owned.get();
        let gen_counter = self.op_gen.get();
        let epoch = gen_counter.fetch_add(1, Ordering::AcqRel) + 1;

        alton_link::spawn_on_link(async move {
            let attempts = if retry_lock { 8 } else { 1 };
            for attempt in 0..attempts {
                if !owned.load(Ordering::Acquire) || gen_counter.load(Ordering::Acquire) != epoch {
                    return;
                }
                match supervisor.start(cfg.clone(), auth_key.clone(), false).await {
                    Ok(()) => {
                        if !owned.load(Ordering::Acquire) || gen_counter.load(Ordering::Acquire) != epoch {
                            supervisor.stop().await;
                            return;
                        }
                        if !cfg!(any(target_os = "ios", target_os = "android")) {
                            let targets = collect_client_tsnet_targets(&home);
                            supervisor.set_allowed_targets(targets).await;
                        }
                        return;
                    }
                    Err(err) => {
                        let lock_busy = err.to_string().contains("already owns built-in Tailscale");
                        if lock_busy && attempt + 1 < attempts {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            continue;
                        }
                        return;
                    }
                }
            }
        });
    }

    pub(crate) fn set_enabled(self, enabled: bool) {
        let home = self.home.get();
        let mut cfg = alton_link::load_tsnet_config(&home);
        cfg.enabled = enabled;
        let _ = alton_link::save_tsnet_config(&home, &cfg);
        if enabled {
            self.launch_client(cfg, None, false);
        } else {
            self.stop_async();
        }
    }

    pub(crate) fn login(self, req: TailscaleLoginRequest) -> Result<(), String> {
        let home = self.home.get();
        let (cfg, auth_key) = alton_link::apply_tsnet_login_config(&home, &req).map_err(|e| format!("{e:#}"))?;
        self.launch_client(cfg, auth_key, false);
        Ok(())
    }

    pub(crate) fn logout(self) {
        let home = self.home.get();
        let _ = alton_link::clear_tsnet_config_on_logout(&home);
        let supervisor = self.supervisor.get();
        let gen_counter = self.op_gen.get();
        gen_counter.fetch_add(1, Ordering::AcqRel);
        alton_link::spawn_on_link(async move {
            let _ = supervisor.logout().await;
        });
    }

    pub(crate) fn on_proxy_changed(self) {
        let owned = self.client_owned.get();
        if !owned.load(Ordering::Acquire) {
            return;
        }
        let supervisor = self.supervisor.get();
        alton_link::spawn_on_link(async move {
            let _ = supervisor.restart_for_proxy().await;
        });
    }

    /// Immediately marks client ownership inactive so no queued client launch can race with `altond`,
    /// then stops any running client-owned `alton-tsnet` off the UI thread.
    pub(crate) async fn release_for_local_host(self) {
        self.client_owned.get().store(false, Ordering::Release);
        self.op_gen.get().fetch_add(1, Ordering::AcqRel);
        let supervisor = self.supervisor.get();
        let _ = crate::host::off_thread(move || {
            alton_link::block_on_link(supervisor.stop());
        })
        .await;
    }

    /// Re-arms client ownership after local `altond` stops (on desktop `set_local_host(false)`),
    /// retrying briefly while `altond` finishes releasing `<ALTON_HOME>/tsnet/owner.lock`.
    pub(crate) fn resume_after_local_host_stopped(self) {
        self.client_owned.get().store(true, Ordering::Release);
        let home = self.home.get();
        let cfg = alton_link::load_tsnet_config(&home);
        if cfg.enabled && alton_link::is_tsnet_available() {
            self.launch_client(cfg, None, true);
        }
    }

    fn stop_async(self) {
        let supervisor = self.supervisor.get();
        let gen_counter = self.op_gen.get();
        gen_counter.fetch_add(1, Ordering::AcqRel);
        alton_link::spawn_on_link(async move {
            supervisor.stop().await;
        });
    }
}

fn collect_client_tsnet_targets(home: &Path) -> Vec<String> {
    let mut targets = Vec::new();
    for folder in alton_link::others(home) {
        for place in alton_link::reach_of(&folder) {
            if let Some(rest) = place.strip_prefix("tsnet:")
                && !targets.iter().any(|t| t == rest)
            {
                targets.push(rest.to_owned());
            }
        }
    }
    targets
}
