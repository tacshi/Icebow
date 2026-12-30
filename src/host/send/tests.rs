use icebow_proto::{PrOffer, PrWatchState, SessionId, SessionState, SessionSummary};

use super::prediction_for;

fn done_session(next: Option<&str>, offer: Option<PrOffer>) -> SessionSummary {
    SessionSummary {
        id: SessionId("w1".into()),
        title: String::new(),
        asked: None,
        projects: Vec::new(),
        state: SessionState::Done,
        says: String::new(),
        updated_ms: 0,
        settled: false,
        next: next.map(str::to_owned),
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: String::new(),
        agents: Vec::new(),
        since_ms: 0,
        turns: 0,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        moving: None,
        pr_watch: offer.map(|pending_offer| PrWatchState {
            number: 146,
            pending_offer: Some(pending_offer),
            ..PrWatchState::default()
        }),
        paused: None,
        from: None,
        role: None,
        team: None,
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
    }
}

#[test]
fn hides_composer_prediction_while_pr_watch_offer_card_is_visible() {
    let with_fix_ci =
        done_session(Some("Fix CI"), Some(PrOffer::FixCi { failed: vec!["Check".into()], url: String::new() }));
    assert_eq!(prediction_for(&with_fix_ci), None);

    let without_offer = done_session(Some("Fix CI"), None);
    assert_eq!(prediction_for(&without_offer).as_deref(), Some("Fix CI"));

    let resolve_conflicts = done_session(Some("Fix CI"), Some(PrOffer::ResolveConflicts { base: "main".into() }));
    assert_eq!(prediction_for(&resolve_conflicts).as_deref(), Some("Fix CI"));
}

#[test]
fn only_plan_mode_choices_stay_ephemeral_for_new_sessions() {
    let opt = |id: &str, name: &str, category: &str| icebow_proto::AgentOption {
        id: id.into(),
        name: name.into(),
        about: String::new(),
        category: category.into(),
        choices: Vec::new(),
        current: String::new(),
        chosen: String::new(),
    };
    let mode = opt("mode", "Mode", "mode");
    assert!(super::is_plan_mode_choice(&mode, "plan"));
    assert!(super::is_plan_mode_choice(&mode, "Plan"));
    assert!(!super::is_plan_mode_choice(&mode, "auto"));
    assert!(!super::is_plan_mode_choice(&mode, "accept-edits"));
    assert!(!super::is_plan_mode_choice(&mode, "default"));

    let approval = opt("approval_mode", "Approval", "");
    assert!(super::is_plan_mode_choice(&approval, "plan-only"));
    assert!(!super::is_plan_mode_choice(&approval, "auto"));

    let model = opt("model", "Model", "model");
    assert!(!super::is_plan_mode_choice(&model, "plan-model"));
}

#[test]
fn options_for_agent_never_fall_back_to_another_providers_options() {
    let model_opt = |value: &str, name: &str| icebow_proto::AgentOption {
        id: "model".into(),
        name: "Model".into(),
        about: String::new(),
        category: "model".into(),
        choices: vec![icebow_proto::OptionChoice { value: value.into(), name: name.into(), about: String::new() }],
        current: value.into(),
        chosen: String::new(),
    };
    let claude_opts = vec![model_opt("sonnet", "Sonnet")];
    let agy_opts = vec![model_opt("gemini-pro", "Gemini Pro")];
    let settings = icebow_proto::HostSettings {
        taking: Some("Claude Code".into()),
        options: claude_opts.clone(),
        agents: vec![
            icebow_proto::AgentOffer {
                id: "claude-agent-acp".into(),
                name: "Claude Code".into(),
                found: true,
                disabled: false,
                options: claude_opts.clone(),
                ..Default::default()
            },
            icebow_proto::AgentOffer {
                id: "agy".into(),
                name: "Antigravity".into(),
                found: true,
                disabled: true,
                options: agy_opts.clone(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    // Open session for an agent missing from `settings.agents` must not show Claude's options.
    assert!(super::options_for_agent(&settings, Some("Codex"), None).is_empty());
    // Open session for an agent present in `settings.agents` gets its own options.
    assert_eq!(super::options_for_agent(&settings, Some("Antigravity"), None), agy_opts);
    // New session pointing at a disabled agent falls back to the host's active `taking` options.
    assert_eq!(super::options_for_agent(&settings, None, Some("agy")), claude_opts);
    // Stale foreign preferred model is filtered out before sending a new session.
    let filtered = super::filter_valid_preferred(
        vec![icebow_proto::Chosen { id: "model".into(), value: "sonnet".into() }],
        &agy_opts,
    );
    assert!(filtered.is_empty());
}
