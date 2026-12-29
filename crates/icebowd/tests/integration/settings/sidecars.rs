//! `@provider` sidecars: invoking, reusing, resetting, reading, model overrides, and mid-sentence hints.
use std::{path::Path, time::Duration};

use super::common::{Person, connected, device, home, scripted_agent, sessions_when, until};
use icebow_client::{By, Update};
use icebow_proto::{
    Call, ConsultSidecar, Quote, Saying, SessionState, SessionSummary, SidecarAccess, SidecarContextMode,
};
use icebowd::{Config, KnownAgent, Running};

fn sidecar_host(home: &Path) -> Running {
    let builder = KnownAgent {
        id: "builder-acp".into(),
        name: "Builder".into(),
        command: scripted_agent(),
        found: true,
        listed: None,
    };
    let second = KnownAgent {
        id: "second-acp".into(),
        name: "Second".into(),
        command: scripted_agent(),
        found: true,
        listed: None,
    };
    icebowd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::from_millis(5),
        agent: None,
        agents: vec![builder, second],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap()
}

/// The sessions once `done` holds for them, as a device that connects now is told them. A sidecar can
/// be done before the answer to the consult that started it, so whoever waited for that answer may
/// have passed over the last it hears of the sidecar.
#[track_caller]
fn sessions_once(home: &Path, done: impl Fn(&[SessionSummary]) -> bool) -> Vec<SessionSummary> {
    let (_client, updates) = device(home);
    sessions_when(&updates, done)
}

#[test]
fn consult_reuse_reset_list_and_read_sidecar_without_touching_main_session() {
    let home = home("sidecars-lifecycle");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    // Start a normal main session with Builder.
    assert!(client.send("Implement feature X", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // Consult @second directly by handle (no presets configured).
    assert!(client.does(Call::Consult(ConsultSidecar {
        session: Some(parent.clone()),
        agent: "second".into(),
        text: "Check for edge cases".into(),
        ..ConsultSidecar::default()
    })));
    let (inv_parent, child1) = until(&updates, |u| match u {
        Update::SidecarInvoked { parent: p, child, handle, .. } if handle == "second" => {
            Some((p.clone(), child.clone()))
        }
        _ => None,
    });
    assert_eq!(inv_parent, parent);

    // Wait for sidecar child to finish; parent turns & agent stay untouched.
    let list = sessions_once(&home, |list| {
        list.iter().any(|s| s.id == child1 && s.turns >= 1 && s.state == SessionState::Done)
    });
    let parent_sum = list.iter().find(|s| s.id == parent).unwrap();
    let child_sum = list.iter().find(|s| s.id == child1).unwrap();
    assert_eq!(parent_sum.turns, 1, "consulting @second must not wake or increment main session");
    assert_eq!(parent_sum.agent, "Builder");
    assert_eq!(child_sum.agent, "Second");
    assert_eq!(child_sum.role.as_ref().map(|r| r.handle.as_str()), Some("second"));
    assert_eq!(child_sum.role.as_ref().map(|r| r.agent_id.as_str()), Some("second-acp"));
    assert_eq!(child_sum.role.as_ref().map(|r| &r.parent), Some(&parent));
    assert_eq!(child_sum.role.as_ref().map(|r| r.access), Some(SidecarAccess::ReadOnly));

    // A fresh watcher on parent sees the durable inline sidecar card pointing at child1.
    let (viewer, viewer_updates) = device(&home);
    connected(&viewer_updates);
    assert!(viewer.watch(&parent));
    let has_card = until(&viewer_updates, |u| match u {
        Update::Steps { session, steps } if *session == parent => {
            steps.iter().find(|s| s.by == By::Role && s.role.as_ref().is_some_and(|r| r.child == child1)).map(|_| true)
        }
        _ => None,
    });
    assert!(has_card);

    // MCP pull RPCs: list_sidecars & read_sidecar.
    let listed = icebow_client::ask_once(&home, Call::ListSidecars { session: parent.clone() }).unwrap();
    assert_eq!(listed["sidecars"].as_array().unwrap().len(), 1);
    assert_eq!(listed["sidecars"][0]["handle"], "second");
    assert_eq!(listed["sidecars"][0]["agent_id"], "second-acp");

    let read = icebow_client::ask_once(
        &home,
        Call::ReadSidecar { session: parent.clone(), agent: "second".into(), include_history: true, child: None },
    )
    .unwrap();
    assert_eq!(read["found"], true);
    assert_eq!(read["child"], child1.0);
    assert!(!read["latest"].as_str().unwrap_or_default().is_empty());

    // Second consult reuses the same persistent sidecar child.
    assert!(client.does(Call::Consult(ConsultSidecar {
        session: Some(parent.clone()),
        agent: "second".into(),
        text: "Check error paths too".into(),
        ..ConsultSidecar::default()
    })));
    let child2 = until(&updates, |u| match u {
        Update::SidecarInvoked { child, handle, .. } if handle == "second" => Some(child.clone()),
        _ => None,
    });
    assert_eq!(child2, child1, "second consult must reuse existing bound sidecar");
    sessions_once(&home, |list| list.iter().any(|s| s.id == child1 && s.turns == 2 && s.state == SessionState::Done));

    // Reset unbinds & archives child1, so next consult spawns a fresh sidecar.
    assert!(client.does(Call::ResetSidecar { session: parent.clone(), agent: "second".into() }));
    sessions_when(&updates, |list| list.iter().any(|s| s.id == child1 && s.archived));

    assert!(client.does(Call::Consult(ConsultSidecar {
        session: Some(parent.clone()),
        agent: "second-acp".into(),
        text: "Fresh eyes pass".into(),
        ..ConsultSidecar::default()
    })));
    let child3 = until(&updates, |u| match u {
        Update::SidecarInvoked { child, handle, .. } if handle == "second" => Some(child.clone()),
        _ => None,
    });
    assert_ne!(child3, child1, "reset must spawn a fresh sidecar session");
    sessions_once(&home, |list| list.iter().any(|s| s.id == child3 && s.turns >= 1 && s.state == SessionState::Done));

    // Escalating access from ReadOnly to Workspace updates the existing sidecar in place without
    // resetting its conversation history.
    assert!(client.does(Call::Consult(ConsultSidecar {
        session: Some(parent.clone()),
        agent: "second".into(),
        access: SidecarAccess::Workspace,
        text: "Apply the patch directly".into(),
        ..ConsultSidecar::default()
    })));
    let child4 = until(&updates, |u| match u {
        Update::SidecarInvoked { child, handle, .. } if handle == "second" => Some(child.clone()),
        _ => None,
    });
    assert_eq!(child4, child3, "changing access level must reuse the existing sidecar in place");
    let list = sessions_once(&home, |list| {
        list.iter().any(|s| {
            s.id == child3
                && !s.archived
                && s.state == SessionState::Done
                && s.turns >= 2
                && s.role.as_ref().map(|r| r.access) == Some(SidecarAccess::Workspace)
        })
    });
    let child4_sum = list.iter().find(|s| s.id == child4).unwrap();
    assert_eq!(child4_sum.role.as_ref().map(|r| r.access), Some(SidecarAccess::Workspace));
}

#[test]
fn a_question_for_a_sidecar_still_at_an_earlier_one_goes_into_its_turn() {
    let home = home("sidecars-busy");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);
    assert!(client.send("Implement feature X", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    let ask = |text: &str, wait_seconds| {
        let asked = ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            text: text.into(),
            wait_seconds,
            ..ConsultSidecar::default()
        };
        icebow_client::ask_once(&home, Call::Consult(asked))
            .map(|value| value["sidecar_invoked"]["child"].as_str().unwrap().to_owned())
    };
    let child = ask("Look into it slowly", None).unwrap();
    sessions_once(&home, |list| list.iter().any(|s| s.id.0 == child && s.state == SessionState::Running));

    assert!(ask("And the lock?", Some(5)).is_err(), "who waits for the reply would hear the earlier question's");
    assert_eq!(ask("And why a queue?", None).unwrap(), child, "it is the same sidecar");
    let list = sessions_once(&home, |list| {
        list.iter().any(|s| s.id.0 == child && s.state == SessionState::Done && s.held.is_empty())
    });
    assert_eq!(list.iter().find(|s| s.id.0 == child).unwrap().turns, 1, "it hears it in the turn it is at");
    let read = icebow_client::ask_once(
        &home,
        Call::ReadSidecar { session: parent, agent: "second".into(), include_history: true, child: None },
    )
    .unwrap();
    assert!(read.to_string().contains("Heard while working: And why a queue?"), "{read}");
}

#[test]
fn blank_new_session_consult_creates_draft_parent_and_injects_or_hints_main() {
    let home = home("sidecars-blank");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    // Consult @second from a blank New Session (session: None).
    assert!(client.does(Call::Consult(ConsultSidecar {
        session: None,
        agent: "second".into(),
        text: "Compare SQLite vs JSON for storage".into(),
        ..ConsultSidecar::default()
    })));
    let (parent, child) = until(&updates, |u| match u {
        Update::SidecarInvoked { parent, child, handle, .. } if handle == "second" => {
            Some((parent.clone(), child.clone()))
        }
        _ => None,
    });

    let list = sessions_once(&home, |list| {
        list.iter().any(|s| s.id == child && s.turns >= 1 && s.state == SessionState::Done)
    });
    let parent_sum = list.iter().find(|s| s.id == parent).unwrap();
    assert_eq!(parent_sum.turns, 0, "draft parent must start at 0 turns");
    assert_eq!(parent_sum.state, SessionState::Done);

    // Watch parent (wait for initial Steps snapshot so the watch is active before sending).
    assert!(client.watch(&parent));
    until(&updates, |u| match u {
        Update::Steps { session, .. } if *session == parent => Some(()),
        _ => None,
    });

    // Mid-sentence mention of @second (has sidecar -> injects output) and @builder (no sidecar -> consult hint).
    assert!(client.does(Call::Send(Saying {
        session: Some(parent.clone()),
        text: "echo prompt: Implement based on @second and ask @builder if needed".into(),
        providers: vec!["second".into(), "builder".into()],
        ..Saying::default()
    })));
    let main_reply = until(&updates, |u| match u {
        Update::Message { session, text, .. } if *session == parent => Some(text.clone()),
        _ => None,
    });
    assert!(main_reply.contains("Output from right-side sidecar @second"), "{main_reply}");
    assert!(main_reply.contains("call `consult` with `agent: \"builder-acp\"`"), "{main_reply}");
}

#[test]
fn consult_wait_returns_reply_and_applies_model_override() {
    let home = home("sidecars-consult-wait");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    assert!(client.send("Start main work", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // First synchronous consult primes Second's advertised model options and returns the finished reply.
    let first = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            context_mode: SidecarContextMode::RepoOnly,
            text: "First check".into(),
            wait_seconds: Some(30),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(first["state"], "done");
    assert!(first["reply"].as_str().unwrap_or_default().contains("First check"), "{first}");

    // Second synchronous consult applies model override `large`.
    let second = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent),
            agent: "second".into(),
            model: Some("large".into()),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Second check".into(),
            wait_seconds: Some(30),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(second["state"], "done");
    let reply = second["reply"].as_str().unwrap_or_default();
    assert!(reply.contains("Set to: model large,"), "{reply}");
}

#[test]
fn a_command_reaches_a_sidecar_alone_and_what_it_was_not_told_follows_with_the_next_words() {
    let home = home("sidecars-command");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);
    assert!(client.send("Chart the tides", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    let ask = |text: &str| {
        let asked = ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            context_mode: SidecarContextMode::RecentSummary,
            text: text.into(),
            wait_seconds: Some(30),
            ..ConsultSidecar::default()
        };
        let answer = icebow_client::ask_once(&home, Call::Consult(asked)).unwrap();
        (answer["child"].as_str().unwrap().to_owned(), answer["reply"].as_str().unwrap().to_owned())
    };
    let (child, reply) = ask("/review echo prompt");
    assert_eq!(reply, "/review echo prompt", "an agent runs a command only when nothing comes before it");

    let (same, reply) = ask("echo prompt: and the harbour?");
    assert_eq!(same, child);
    assert!(reply.contains("Chart the tides"), "it hears of the main session now: {reply}");
    assert!(reply.ends_with("User request:\necho prompt: and the harbour?"), "{reply}");

    let (_, reply) = ask("echo prompt: and the moon?");
    assert_eq!(reply, "echo prompt: and the moon?", "it is told once");

    // What the main session does meanwhile waits for the words after a command too, also when those
    // are said in the sidecar itself.
    assert!(client.does(Call::Send(Saying {
        session: Some(parent.clone()),
        text: "Now the storms".into(),
        ..Saying::default()
    })));
    sessions_once(&home, |list| list.iter().any(|s| s.id == parent && s.turns == 2 && s.state == SessionState::Done));
    assert_eq!(ask("/review echo prompt").1, "/review echo prompt");
    assert_eq!(ask("/tidy echo prompt").1, "/tidy echo prompt");
    let reply = said_in(&home, &child, "echo prompt: anything new?");
    assert_eq!(reply.matches("Updates in main session since your last turn:").count(), 1, "{reply}");
    assert!(reply.contains("User in main session:\nNow the storms"), "{reply}");
    assert!(reply.ends_with("User request:\necho prompt: anything new?"), "{reply}");
}

/// What a sidecar answers `text`, said in the sidecar itself.
fn said_in(home: &Path, child: &str, text: &str) -> String {
    let child = icebow_proto::SessionId(child.to_owned());
    let (client, updates) = device(home);
    connected(&updates);
    assert!(client.watch(&child));
    until(&updates, |u| match u {
        Update::Steps { session, .. } if *session == child => Some(()),
        _ => None,
    });
    assert!(client.does(Call::Send(Saying { session: Some(child.clone()), text: text.into(), ..Saying::default() })));
    until(&updates, |u| match u {
        Update::Message { session, text: said, .. } if *session == child && said.contains(text) => Some(said.clone()),
        _ => None,
    })
}

#[test]
fn a_command_for_another_computers_sidecar_is_said_alone_and_the_person_is_told_what_was_not_copied() {
    let home = home("sidecars-command-far");
    let _host = sidecar_host(&home);
    let (_client, updates) = device(&home);
    connected(&updates);
    let asked = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            agent: "second".into(),
            text: "/review echo prompt".into(),
            wait_seconds: Some(30),
            remote_parent: Some(icebow_proto::SessionId("w-parent-remote".into())),
            remote_parent_host: Some(icebow_proto::HostId("a".repeat(64))),
            remote_parent_computer: Some("RockyMac".into()),
            remote_context: Some("Full goal and diff pack".into()),
            remote_missed: vec![icebow_proto::MissedMirror {
                name: "tides".into(),
                why: "it is too large to copy".into(),
            }],
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(asked["reply"], "/review echo prompt", "{asked}");
    let child = asked["child"].as_str().unwrap().to_owned();

    // The sidecar cannot be told that what it reads may be old, so the person is.
    let (viewer, seen) = device(&home);
    connected(&seen);
    assert!(viewer.watch(&icebow_proto::SessionId(child.clone())));
    let notice =
        "tides was not copied here for this command, so the answer may be out of date: it is too large to copy.";
    until(&seen, |u| match u {
        Update::Steps { steps, .. } => steps.iter().any(|step| step.text == notice).then_some(()),
        _ => None,
    });

    // Its parent's computer is not asked for what comes next, and still it is told all of it.
    let reply = said_in(&home, &child, "echo prompt: and now?");
    assert!(reply.starts_with("Parent session w-parent-remote on RockyMac."), "{reply}");
    assert!(reply.ends_with("Full goal and diff pack\n\nUser request:\necho prompt: and now?"), "{reply}");
    let reply = said_in(&home, &child, "echo prompt: and then?");
    assert_eq!(reply, "echo prompt: and then?", "it is told once");
}

#[test]
fn consult_current_main_provider_applies_effort_alone_and_with_model_without_touching_main() {
    let home = home("sidecars-same-provider-effort");
    let mut cmd = scripted_agent();
    cmd.push("--effort".into());
    let builder =
        KnownAgent { id: "builder-acp".into(), name: "Builder".into(), command: cmd, found: true, listed: None };
    let _host = icebowd::start(Config {
        home: home.clone(),
        pace: Duration::from_millis(5),
        agent: None,
        agents: vec![builder],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (client, updates) = device(&home);
    connected(&updates);

    // Start a Main session with Builder (primes advertised `thought_level` + `model` options).
    assert!(client.send("Start main work", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // 1. Change ONLY effort (`low`) on the current provider without changing model.
    let low_only = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "builder".into(),
            effort: Some("low".into()),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Quick pass with low effort".into(),
            wait_seconds: Some(30),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(low_only["state"], "done");
    assert_eq!(low_only["effort"], "Low");
    let child_id = low_only["child"].as_str().unwrap().to_owned();
    assert_ne!(child_id, parent.0);
    let reply = low_only["reply"].as_str().unwrap_or_default();
    assert!(reply.contains("Set to: model default, mode ask, effort low."), "{reply}");

    // 2. Change BOTH model (`large`) AND effort (`medium`) on the reused sidecar. Even though
    // the scripted agent lists `thought_level` before `model` and resets effort on model change,
    // model must be applied first so effort `medium` sticks.
    let both = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "builder".into(),
            model: Some("large".into()),
            effort: Some("medium".into()),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Deeper pass with large + medium".into(),
            wait_seconds: Some(30),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(both["state"], "done");
    assert_eq!(both["model"], "Large");
    assert_eq!(both["effort"], "Medium");
    assert_eq!(both["child"].as_str(), Some(child_id.as_str()));
    let reply = both["reply"].as_str().unwrap_or_default();
    assert!(reply.contains("Set to: model large, mode ask, effort medium."), "{reply}");

    // 3. Change effort back up to `high` on the reused sidecar.
    let high = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "builder".into(),
            effort: Some("high".into()),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Full reasoning pass".into(),
            wait_seconds: Some(30),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(high["state"], "done");
    assert_eq!(high["effort"], "High");
    let reply = high["reply"].as_str().unwrap_or_default();
    assert!(reply.contains("Set to: model large, mode ask, effort high."), "{reply}");

    // Main session stays untouched.
    let list = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id.0 == child_id && s.turns == 3 && s.state == SessionState::Done)
    });
    let parent_sum = list.iter().find(|s| s.id == parent).unwrap();
    let child_sum = list.iter().find(|s| s.id.0 == child_id).unwrap();
    assert_eq!(parent_sum.turns, 1, "consulting @builder must not wake main session");
    assert!(parent_sum.chosen.is_empty(), "sidecar effort/model overrides must not leak to main");
    assert_eq!(child_sum.role.as_ref().and_then(|r| r.model.as_deref()), Some("Large"));
    assert_eq!(child_sum.role.as_ref().and_then(|r| r.effort.as_deref()), Some("High"));
}

#[test]
fn sync_config_merges_instructions_and_own_words() {
    let mac_home = home("sync-mac");
    let pc_home = home("sync-pc");
    let _mac = sidecar_host(&mac_home);
    let _pc = sidecar_host(&pc_home);
    let (mac, mac_updates) = device(&mac_home);
    let (pc, pc_updates) = device(&pc_home);
    connected(&mac_updates);
    connected(&pc_updates);

    assert!(mac.does(super::set("instruction:tidying", "Never delete branches.")));
    assert!(mac.does(super::set("instruction-off:tools", "true")));
    assert!(mac.does(super::set("own-words", "Answer concisely.")));

    let mac_settings = super::settings_where(&mac_updates, |s| {
        s.own_words == "Answer concisely." && s.instructions.iter().any(|p| p.id == "tools" && p.off)
    });
    let mac_cfg = mac_settings.shared_config.expect("host advertises shared_config");

    assert!(pc.does(Call::SyncConfig { config: mac_cfg }));
    let pc_settings = super::settings_where(&pc_updates, |s| {
        s.own_words == "Answer concisely."
            && s.instructions.iter().any(|p| p.id == "tidying" && p.yours.as_deref() == Some("Never delete branches."))
            && s.instructions.iter().any(|p| p.id == "tools" && p.off)
    });
    assert!(pc_settings.shared_config.is_some());
}

#[test]
fn sync_config_merges_agent_preferences_without_breaking_missing_default() {
    let mac_home = home("sync-agents-mac");
    let pc_home = home("sync-agents-pc");
    let _mac = sidecar_host(&mac_home);
    let _pc = sidecar_host(&pc_home);
    let (mac, mac_updates) = device(&mac_home);
    let (pc, pc_updates) = device(&pc_home);
    connected(&mac_updates);
    connected(&pc_updates);

    assert!(mac.does(super::set("auto_failover", "true")));
    assert!(mac.does(super::set("compact_at", "300000")));
    assert!(mac.does(super::set("guardian", "false")));

    let mac_settings =
        super::settings_where(&mac_updates, |s| s.auto_failover && s.compact_at == 300_000 && !s.guardian);
    let mut mac_cfg = mac_settings.shared_config.expect("host advertises shared_config");
    // Simulate a default provider that is not installed on `pc`.
    mac_cfg.agents.default_agent =
        icebow_proto::SyncedText { updated_ms: 9_999_999_999_999, text: "missing-provider".into() };

    assert!(pc.does(Call::SyncConfig { config: mac_cfg }));
    let pc_settings = super::settings_where(&pc_updates, |s| s.auto_failover && s.compact_at == 300_000 && !s.guardian);
    assert_ne!(pc_settings.agent, "missing-provider", "missing synced default must not overwrite local runnable agent");
    let pc_cfg = pc_settings.shared_config.expect("pc advertises updated shared_config");
    assert_eq!(pc_cfg.agents.default_agent.text, "missing-provider");
    assert!(pc_cfg.agents.default_agent.updated_ms > 0);
}

#[test]
fn quoting_sidecar_reply_with_multibyte_utf8_reaches_main_without_stalling() {
    let home = home("sidecars-quote-utf8");
    let plugin_dir = home.join("plugins").join("demo-src");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(
        plugin_dir.join("icebow-plugin.json"),
        r#"{"id":"demo-src","name":"Demo Source","version":"0.1.0","icebow":">=0.1.0","tier":"subprocess","runtime":{"command":["sh","-c","exit 0"]},"inject":["sources"],"sources":[{"prefix":"demo","label":"Demo"}]}"#,
    )
    .unwrap();
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    assert!(client.does(Call::Send(Saying { text: "Draft Phase 1 plan".into(), ..Saying::default() })));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns == 1 && s.state == SessionState::Done)
    });

    let quote = Quote::sidecar("codex", "Yes \u{2014} there are **4 design blockers** and \u{2018}edge cases\u{2019}.");
    assert!(client.does(Call::Send(Saying {
        session: Some(parent.clone()),
        text: String::new(),
        about: vec![quote],
        ..Saying::default()
    })));
    let done = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns == 2 && s.state == SessionState::Done)
    });
    let summary = done.iter().find(|s| s.id == parent).unwrap();
    assert_eq!(summary.turns, 2);
    assert_eq!(summary.state, SessionState::Done);
}

#[test]
fn sidecar_syncs_main_followups_from_right_stage_and_supports_read_main() {
    let home = home("sidecars-main-followup");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    // Turn 1 in Main.
    assert!(client.send("Draft Goals design v1", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns == 1 && s.state == SessionState::Done)
    });

    // Open @second sidecar (Auto mode).
    let first = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            text: "Review v1".into(),
            wait_seconds: Some(30),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    let child = icebow_proto::SessionId(first["child"].as_str().unwrap().to_owned());
    assert_eq!(first["state"], "done");

    // Turn 2 in Main: user shares sidecar's critique and Main updates its proposal.
    let quote = Quote::sidecar("second", "Sidecar critique already in sidecar thread.");
    assert!(client.does(Call::Send(Saying {
        session: Some(parent.clone()),
        text: "Revised proposal: Option 2 with bundled plugin".into(),
        about: vec![quote],
        ..Saying::default()
    })));
    sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns == 2 && s.state == SessionState::Done)
    });

    // Follow up directly in Right Stage (plain Call::Send to the sidecar session).
    assert!(client.watch(&child));
    assert!(client.does(Call::Send(Saying {
        session: Some(child.clone()),
        text: "Read the updated proposal".into(),
        ..Saying::default()
    })));
    sessions_when(&updates, |list| list.iter().any(|s| s.id == child && s.turns == 2 && s.state == SessionState::Done));
    let read_after_right_stage = icebow_client::ask_once(
        &home,
        Call::ReadSidecar { session: parent.clone(), agent: "second".into(), include_history: false, child: None },
    )
    .unwrap();
    let reply2 = read_after_right_stage["latest"].as_str().unwrap_or_default();
    assert!(reply2.contains("Updates in main session since your last turn:"), "{reply2}");
    assert!(reply2.contains("Option 2 with bundled plugin"), "{reply2}");
    let (user_section, _) = reply2.split_once("Main session replied:").unwrap_or((reply2, ""));
    assert!(user_section.contains("[Quoted your earlier reply]"), "{reply2}");
    assert!(!user_section.contains("Sidecar critique already in sidecar thread."), "{reply2}");
    assert!(reply2.contains("Read the updated proposal"), "{reply2}");

    // Another Right Stage follow-up while Main has not changed should not re-inject the old delta.
    assert!(client.does(Call::Send(Saying {
        session: Some(child.clone()),
        text: "Any edge cases?".into(),
        ..Saying::default()
    })));
    sessions_when(&updates, |list| list.iter().any(|s| s.id == child && s.turns == 3 && s.state == SessionState::Done));
    let read_no_delta = icebow_client::ask_once(
        &home,
        Call::ReadSidecar { session: parent.clone(), agent: "second".into(), include_history: false, child: None },
    )
    .unwrap();
    let reply3 = read_no_delta["latest"].as_str().unwrap_or_default();
    assert!(!reply3.contains("Updates in main session since your last turn:"), "{reply3}");
    assert!(reply3.contains("Any edge cases?"), "{reply3}");

    // MCP read_main returns Main's latest reply and history for a sidecar, and found:false for Main itself.
    let main_from_sidecar = icebow_client::ask_once(
        &home,
        Call::ReadMain {
            session: child.clone(),
            include_history: true,
            direct: false,
            from_child: None,
            from_handle: None,
        },
    )
    .unwrap();
    assert_eq!(main_from_sidecar["found"], true);
    assert_eq!(main_from_sidecar["session"], parent.0);
    assert!(
        main_from_sidecar["latest"].as_str().unwrap_or_default().contains("Option 2 with bundled plugin"),
        "{main_from_sidecar}"
    );
    assert!(main_from_sidecar["history"].as_array().is_some_and(|h| h.len() >= 3), "{main_from_sidecar}");

    let main_from_parent = icebow_client::ask_once(
        &home,
        Call::ReadMain {
            session: parent.clone(),
            include_history: false,
            direct: false,
            from_child: None,
            from_handle: None,
        },
    )
    .unwrap();
    assert_eq!(main_from_parent["found"], false);

    // Explicit RepoOnly sidecar does not auto-inject Main chat deltas on follow-up.
    assert!(client.does(Call::ResetSidecar { session: parent.clone(), agent: "second".into() }));
    sessions_when(&updates, |list| list.iter().any(|s| s.id == child && s.archived));

    let ro_first = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Unbiased check".into(),
            wait_seconds: Some(30),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    let ro_child = icebow_proto::SessionId(ro_first["child"].as_str().unwrap().to_owned());

    assert!(client.does(Call::Send(Saying {
        session: Some(parent.clone()),
        text: "Secret main framing".into(),
        ..Saying::default()
    })));
    sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns == 3 && s.state == SessionState::Done)
    });

    assert!(client.does(Call::Send(Saying {
        session: Some(ro_child.clone()),
        text: "Check again".into(),
        ..Saying::default()
    })));
    sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == ro_child && s.turns == 2 && s.state == SessionState::Done)
    });
    let ro_reply = icebow_client::ask_once(
        &home,
        Call::ReadSidecar { session: parent.clone(), agent: "second".into(), include_history: false, child: None },
    )
    .unwrap();
    assert!(
        !ro_reply["latest"].as_str().unwrap_or_default().contains("Secret main framing"),
        "RepoOnly sidecar must not auto-inject Main chat: {ro_reply}"
    );
}

#[test]
fn sidecar_attachments_are_recorded_and_served_on_first_and_followup_turns() {
    let home = home("sidecars-attachments");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    assert!(client.send("Main session task", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    let desk = home.join("desk");
    std::fs::create_dir_all(&desk).unwrap();
    let first = desk.join("first.png");
    std::fs::write(&first, b"PNG first image bytes").unwrap();
    let first_path = first.to_string_lossy().into_owned();

    // Turn 1: create sidecar with an attached image.
    assert!(client.does(Call::Consult(ConsultSidecar {
        session: Some(parent.clone()),
        agent: "second".into(),
        text: "What does this mean?".into(),
        files: vec![first_path],
        ..ConsultSidecar::default()
    })));
    let child = until(&updates, |u| match u {
        Update::SidecarInvoked { child, handle, .. } if handle == "second" => Some(child.clone()),
        _ => None,
    });
    let list = sessions_once(&home, |list| {
        list.iter().any(|s| {
            s.id == child
                && s.turns >= 1
                && s.state == SessionState::Done
                && s.attached.as_ref().is_some_and(|a| a.files == 1)
        })
    });
    let child_sum = list.iter().find(|s| s.id == child).unwrap();
    assert_eq!(child_sum.attached.as_ref().map(|a| a.files), Some(1));

    let (viewer, viewer_updates) = device(&home);
    connected(&viewer_updates);
    assert!(viewer.watch(&child));
    let first_steps = until(&viewer_updates, |u| match u {
        Update::Steps { session, steps } if *session == child && !steps.is_empty() => Some(steps.clone()),
        _ => None,
    });
    assert!(
        first_steps.iter().any(|s| s.by == By::Moment && s.text == "Attached first.png"),
        "expected Attached moment on turn 1: {first_steps:?}"
    );

    assert!(client.does(Call::Attached { session: child.clone() }));
    let (from, listed) = until(&updates, |u| match u {
        Update::Attached { session, from, files } if *session == child => Some((from.clone(), files.clone())),
        _ => None,
    });
    assert_eq!(listed.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["first.png"]);
    let url_path = |base: &str, file: &icebow_proto::HandedFile| {
        format!("/{}", icebow_client::address(base, file).splitn(4, '/').nth(3).unwrap())
    };
    let served1 = super::common::send("GET", &from, &url_path(&from, &listed[0]), &[]);
    assert!(served1.starts_with("HTTP/1.1 200") && served1.contains("Content-Type: image/png"), "{served1}");

    // Turn 2: follow-up consult on the same sidecar with a second image.
    let second = desk.join("second.png");
    std::fs::write(&second, b"PNG second image bytes").unwrap();
    let second_path = second.to_string_lossy().into_owned();
    assert!(client.does(Call::Consult(ConsultSidecar {
        session: Some(parent),
        agent: "second".into(),
        text: "And what about this one?".into(),
        files: vec![second_path],
        ..ConsultSidecar::default()
    })));
    sessions_when(&updates, |list| {
        list.iter().any(|s| {
            s.id == child
                && s.turns == 2
                && s.state == SessionState::Done
                && s.attached.as_ref().is_some_and(|a| a.files == 2)
        })
    });
    let (viewer2, viewer2_updates) = device(&home);
    connected(&viewer2_updates);
    assert!(viewer2.watch(&child));
    let later_files = until(&viewer2_updates, |u| match u {
        Update::Steps { session, steps } if *session == child => {
            let names: Vec<Vec<String>> = steps
                .iter()
                .filter(|s| s.by == By::Person)
                .map(|s| s.files.iter().map(|f| f.name.clone()).collect())
                .collect();
            (!names.is_empty()).then_some(names)
        }
        _ => None,
    });
    assert_eq!(later_files, vec![vec!["second.png".to_owned()]]);

    assert!(client.does(Call::Attached { session: child.clone() }));
    let (from2, listed2) = until(&updates, |u| match u {
        Update::Attached { session, from, files } if *session == child && files.len() == 2 => {
            Some((from.clone(), files.clone()))
        }
        _ => None,
    });
    assert_eq!(listed2.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["first.png", "second.png"]);
    let served2 = super::common::send("GET", &from2, &url_path(&from2, &listed2[1]), &[]);
    assert!(served2.starts_with("HTTP/1.1 200") && served2.contains("Content-Type: image/png"), "{served2}");
}

#[test]
fn stale_remote_child_signals_retry_instead_of_spawning_contextless_thread() {
    let home = home("sidecars-stale-remote");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    let remote_parent = icebow_proto::SessionId("w-parent-remote".into());
    let remote_parent_host = icebow_proto::HostId("a".repeat(64));

    // Initial remote consult creates a read-only sidecar child on this peer.
    let created = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            agent: "second".into(),
            text: "Review this change".into(),
            wait_seconds: Some(30),
            remote_parent: Some(remote_parent.clone()),
            remote_parent_host: Some(remote_parent_host.clone()),
            remote_parent_computer: Some("RockyMac".into()),
            remote_context: Some("Full goal and diff pack".into()),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    let child = icebow_proto::SessionId(created["sidecar_invoked"]["child"].as_str().unwrap().to_owned());
    assert!(created["reply"].as_str().unwrap_or_default().contains("Full goal and diff pack"), "{created}");

    // Archive the child on the peer to simulate a stale remote_child binding on the parent.
    assert!(client.does(Call::Archive { session: child.clone(), archived: true }));
    sessions_when(&updates, |list| list.iter().any(|s| s.id == child && s.archived));

    // Sending a follow-up referencing the archived remote_child must return stale_remote_child
    // instead of silently spawning a context-less thread.
    let stale_archived = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            agent: "second".into(),
            text: "Follow-up".into(),
            // Wait mode is what MCP `consult` always uses; the stale signal must survive it.
            wait_seconds: Some(30),
            remote_parent: Some(remote_parent.clone()),
            remote_parent_host: Some(remote_parent_host.clone()),
            remote_child: Some(child.clone()),
            remote_context: Some("Tiny delta only".into()),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(stale_archived["stale_remote_child"], true, "{stale_archived}");
    assert!(stale_archived.get("sidecar_invoked").is_none(), "{stale_archived}");

    // Same for a completely missing remote_child ID.
    let stale_missing = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            agent: "second".into(),
            text: "Follow-up".into(),
            remote_parent: Some(remote_parent.clone()),
            remote_parent_host: Some(remote_parent_host.clone()),
            remote_child: Some(icebow_proto::SessionId("w-gone".into())),
            remote_context: Some("Tiny delta only".into()),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(stale_missing["stale_remote_child"], true, "{stale_missing}");

    // Retrying with remote_child: None and the rebuilt full context pack succeeds cleanly.
    let fresh = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            agent: "second".into(),
            text: "Follow-up".into(),
            wait_seconds: Some(30),
            remote_parent: Some(remote_parent),
            remote_parent_host: Some(remote_parent_host),
            remote_parent_computer: Some("RockyMac".into()),
            remote_child: None,
            remote_context: Some("Rebuilt full context pack".into()),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    let fresh_child = icebow_proto::SessionId(fresh["sidecar_invoked"]["child"].as_str().unwrap().to_owned());
    assert_ne!(fresh_child, child);
    assert!(fresh["reply"].as_str().unwrap_or_default().contains("Rebuilt full context pack"), "{fresh}");
}

#[test]
fn swapping_sidecar_binding_archives_displaced_local_child() {
    let home = home("sidecars-swap-retire");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    assert!(client.send("Main task", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // Start a local ReadOnly sidecar for `second`.
    let first = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            access: SidecarAccess::ReadOnly,
            text: "First check".into(),
            wait_seconds: Some(30),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    let child1 = icebow_proto::SessionId(first["child"].as_str().unwrap().to_owned());

    // Resetting the sidecar binding archives the displaced first child and spawns a fresh child.
    let second = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            access: SidecarAccess::Workspace,
            text: "Now apply the fix".into(),
            reset: true,
            wait_seconds: Some(30),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    let child2 = icebow_proto::SessionId(second["child"].as_str().unwrap().to_owned());
    assert_ne!(child2, child1);

    // The displaced first child must be archived, not left alive alongside child2.
    sessions_when(&updates, |list| list.iter().any(|s| s.id == child1 && s.archived));
    sessions_when(&updates, |list| list.iter().any(|s| s.id == child2 && !s.archived && s.state == SessionState::Done));
}

#[test]
fn remote_sidecar_followup_updates_access_from_read_only_to_workspace_in_place() {
    let home = home("sidecars-remote-access-upgrade");
    let _host = sidecar_host(&home);
    let (_client, updates) = device(&home);
    connected(&updates);

    let remote_parent = icebow_proto::SessionId("w-parent-upgrade".into());
    let remote_parent_host = icebow_proto::HostId("b".repeat(64));

    // Initial remote consult starts in ReadOnly mode.
    let created = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            agent: "second".into(),
            access: SidecarAccess::ReadOnly,
            text: "Inspect first".into(),
            wait_seconds: Some(30),
            remote_parent: Some(remote_parent.clone()),
            remote_parent_host: Some(remote_parent_host.clone()),
            remote_parent_computer: Some("RockyMac".into()),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    let child = icebow_proto::SessionId(created["sidecar_invoked"]["child"].as_str().unwrap().to_owned());
    assert_eq!(created["sidecar_invoked"]["access"], "read_only", "{created}");
    sessions_when(&updates, |list| {
        list.iter().any(|s| {
            s.id == child
                && s.state == SessionState::Done
                && s.role.as_ref().map(|r| r.access) == Some(SidecarAccess::ReadOnly)
        })
    });

    // Follow-up remote consult with Workspace permission must upgrade the existing child in place.
    let upgraded = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            agent: "second".into(),
            access: SidecarAccess::Workspace,
            text: "Now apply the fix".into(),
            wait_seconds: Some(30),
            remote_parent: Some(remote_parent),
            remote_parent_host: Some(remote_parent_host),
            remote_parent_computer: Some("RockyMac".into()),
            remote_child: Some(child.clone()),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(upgraded["sidecar_invoked"]["child"].as_str(), Some(child.0.as_str()), "{upgraded}");
    assert_eq!(upgraded["sidecar_invoked"]["access"], "workspace", "{upgraded}");
    sessions_when(&updates, |list| {
        list.iter().any(|s| {
            s.id == child
                && !s.archived
                && s.state == SessionState::Done
                && s.turns >= 2
                && s.role.as_ref().map(|r| r.access) == Some(SidecarAccess::Workspace)
        })
    });
}

#[test]
fn set_sidecar_access_updates_in_place_without_reset_and_can_retry() {
    let home = home("sidecars-set-access");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    assert!(client.does(Call::Send(Saying { text: "Main task".into(), ..Saying::default() })));
    let parent = until(&updates, |u| match u {
        Update::Sessions(list) => list.iter().find(|s| s.role.is_none()).map(|s| s.id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    assert!(client.does(Call::Consult(ConsultSidecar {
        session: Some(parent.clone()),
        agent: "second".into(),
        access: SidecarAccess::ReadOnly,
        text: "Inspect first".into(),
        ..ConsultSidecar::default()
    })));
    let child = until(&updates, |u| match u {
        Update::SidecarInvoked { child, handle, .. } if handle == "second" => Some(child.clone()),
        _ => None,
    });
    let before = sessions_once(&home, |list| {
        list.iter().any(|s| s.id == child && s.state == SessionState::Done && s.turns >= 1)
    });
    let child_before = before.iter().find(|s| s.id == child).unwrap();
    assert_eq!(child_before.role.as_ref().map(|r| r.access), Some(SidecarAccess::ReadOnly));
    let turns_before = child_before.turns;

    // Upgrade permission in-place with retry: keeps the same child session and runs a retry turn.
    assert!(client.does(Call::SetSidecarAccess {
        session: child.clone(),
        access: SidecarAccess::Workspace,
        retry: true,
    }));
    let after = sessions_when(&updates, |list| {
        list.iter().any(|s| {
            s.id == child
                && !s.archived
                && s.state == SessionState::Done
                && s.turns > turns_before
                && s.role.as_ref().map(|r| r.access) == Some(SidecarAccess::Workspace)
        })
    });
    let child_after = after.iter().find(|s| s.id == child).unwrap();
    assert_eq!(child_after.role.as_ref().map(|r| r.access), Some(SidecarAccess::Workspace));
}

#[test]
fn human_sidecar_consult_clears_parent_draft_across_devices_while_wait_and_errors_preserve_it() {
    let home = home("sidecars-draft-clear");
    let _host = sidecar_host(&home);
    let (mac, mac_updates) = device(&home);
    let (phone, phone_updates) = device(&home);
    connected(&mac_updates);
    connected(&phone_updates);

    // Start a parent session.
    assert!(mac.send("Implement feature X", &[], None, None));
    let parent = until(&mac_updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&mac_updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // Mac syncs an unfinished @second draft; phone sees it live (rev 1).
    assert!(mac.does(Call::Draft {
        session: parent.clone(),
        text: "@second Review carefully, than ru".into(),
        origin: "mac-1".into(),
    }));
    sessions_when(&phone_updates, |list| {
        list.iter()
            .find(|s| s.id == parent)
            .and_then(|s| s.draft.as_ref())
            .is_some_and(|d| d.text == "@second Review carefully, than ru" && d.rev == 1)
    });

    // A failing consult (unknown provider) must not wipe the unsent draft.
    assert!(
        icebow_client::ask_once(
            &home,
            Call::Consult(ConsultSidecar {
                session: Some(parent.clone()),
                agent: "no-such-provider".into(),
                text: "Review carefully".into(),
                ..ConsultSidecar::default()
            }),
        )
        .is_err()
    );
    let draft_after_err = icebow_client::ask_once(
        &home,
        Call::Draft {
            session: parent.clone(),
            text: "@second Review carefully, than ru".into(),
            origin: "mac-1".into(),
        },
    );
    assert!(draft_after_err.is_ok());

    // Human composer consult (wait_seconds: None) clears the parent draft across devices (rev 2).
    assert!(mac.does(Call::Consult(ConsultSidecar {
        session: Some(parent.clone()),
        agent: "second".into(),
        text: "Review carefully, then run tests".into(),
        ..ConsultSidecar::default()
    })));
    let cleared = sessions_when(&phone_updates, |list| {
        list.iter()
            .find(|s| s.id == parent)
            .and_then(|s| s.draft.as_ref())
            .is_some_and(|d| d.text.is_empty() && d.origin.is_empty() && d.rev == 2)
    });
    assert!(cleared.iter().any(|s| s.role.as_ref().is_some_and(|r| r.parent == parent && r.handle == "second")));
    let child = until(&mac_updates, |u| match u {
        Update::SidecarInvoked { child, handle, .. } if handle == "second" => Some(child.clone()),
        _ => None,
    });
    sessions_once(&home, |list| list.iter().any(|s| s.id == child && s.turns >= 1 && s.state == SessionState::Done));

    // User types a new draft while an agent/MCP wait-mode consult runs; wait-mode consult must preserve the draft.
    assert!(phone.does(Call::Draft {
        session: parent.clone(),
        text: "Unsent note for main".into(),
        origin: "ios-2".into(),
    }));
    sessions_when(&mac_updates, |list| {
        list.iter()
            .find(|s| s.id == parent)
            .and_then(|s| s.draft.as_ref())
            .is_some_and(|d| d.text == "Unsent note for main" && d.rev == 3)
    });
    let waited = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            text: "Quick background check".into(),
            wait_seconds: Some(30),
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(waited["state"], "done");

    // Verify a follow-up human composer consult clears the parent draft (rev 4, proving rev 3 stayed intact).
    assert!(mac.does(Call::Consult(ConsultSidecar {
        session: Some(parent.clone()),
        agent: "second".into(),
        text: "Follow up on the findings".into(),
        ..ConsultSidecar::default()
    })));
    let cleared_again = sessions_when(&phone_updates, |list| {
        list.iter()
            .find(|s| s.id == parent)
            .and_then(|s| s.draft.as_ref())
            .is_some_and(|d| d.text.is_empty() && d.origin.is_empty() && d.rev == 4)
    });
    assert_eq!(cleared_again.iter().find(|s| s.id == parent).unwrap().draft.as_ref().unwrap().rev, 4);
}

#[test]
fn sidecar_review_quoted_into_main_or_after_provider_switch_keeps_session_title() {
    let home = home("sidecar-review-keeps-title");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    assert!(client.send("Design team creation Canvas, call it Team creation Canvas design", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    let done = sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));
    assert_eq!(done.iter().find(|s| s.id == parent).unwrap().title, "Team creation Canvas design");

    // Consulting @second for a review that emits `session_info_update` must rename neither main nor sidecar.
    assert!(client.does(Call::Consult(ConsultSidecar {
        session: Some(parent.clone()),
        agent: "second".into(),
        text: "Review this change, call it Review team creation Canvas design".into(),
        ..ConsultSidecar::default()
    })));
    let child = until(&updates, |u| match u {
        Update::SidecarInvoked { child, handle, .. } if handle == "second" => Some(child.clone()),
        _ => None,
    });
    let after_review = sessions_once(&home, |list| {
        list.iter().any(|s| s.id == child && s.turns >= 1 && s.state == SessionState::Done)
    });
    assert_eq!(after_review.iter().find(|s| s.id == parent).unwrap().title, "Team creation Canvas design");
    assert_eq!(after_review.iter().find(|s| s.id == child).unwrap().title, "Second (@second)");

    // Switching the main session's provider and sending the quoted review back must still keep the title.
    assert!(client.does(Call::SwitchAgent {
        session: parent.clone(),
        agent: "Second".into(),
        resume: false,
        interrupt: false,
        chosen: Vec::new(),
    }));
    sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.agent == "Second" && s.state == SessionState::Done)
    });
    assert!(client.does(Call::Send(Saying {
        session: Some(parent.clone()),
        about: vec![Quote::sidecar(
            "second",
            "The change isn't ready to commit, call it Review team creation Canvas design"
        )],
        ..Saying::default()
    })));
    let after_followup = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns >= 2 && s.state == SessionState::Done)
    });
    assert_eq!(after_followup.iter().find(|s| s.id == parent).unwrap().title, "Team creation Canvas design");
}
