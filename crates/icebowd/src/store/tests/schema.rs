//! What a store is made of.

use super::*;

/// Every table, and its columns.
const TABLES: &[(&str, &str)] = &[
    ("brought", "session_id said turns touched_ms"),
    ("canvas_events", "seq scope producer canvas_id action payload at_ms"),
    ("canvases", "scope producer id title rev html state focus updated_ms display height mcp_app"),
    ("claims", "name session_id what label why since_ms"),
    ("devices", "id name added_ms given"),
    ("inherited_pictures", "session_id owner name"),
    ("items", "session_id seq body at_ms"),
    ("messages_fts", "text"),
    ("meta", "key value"),
    ("plugin_cursors", "plugin last_seq failed_seq failed_attempts updated_ms"),
    ("plugin_outbox", "seq event session_id payload at_ms"),
    ("plugin_schedules", "plugin schedule_id spec declarative next_run_ms last_run_ms last_status"),
    (
        "plugin_webhook_queue",
        "seq plugin webhook_id delivery_id headers_json body received_ms attempts next_try_ms queued_ms",
    ),
    ("plugin_webhook_seen", "plugin delivery_id seen_ms"),
    ("pr_reviews", "forge forge_host repo number head_sha session_id reviewed_ms"),
    ("projects", "id name path repository github added_ms managed forge forge_host forge_repo"),
    ("push_tokens", "device token sandbox key kind given_ms"),
    (
        "schedule_runs",
        "id schedule_id session_id begun_ms ended_ms outcome detail summary commit_sha quiet_reported taken_over",
    ),
    ("session_children", "parent_session_id child_host child_session"),
    (
        "session_github_links",
        "session_id forge forge_host kind repo number title url state head_sha draft linked_ms linked_turn",
    ),
    ("session_moves", "session_id stage told asked left_as parcel"),
    ("session_pending_prepare", "session_id repos_json branching_json preferred_base prompt_json"),
    ("session_plugin_links", "session_id plugin item_id kind_label title url canvas linked_ms"),
    ("session_plugin_origins", "session_id plugin meta updated_ms"),
    ("session_projects", "session_id position name path origin branch made"),
    ("session_role_hooks", "session_id role diff"),
    (
        "session_roles",
        "parent_session_id role child_session_id parent_seen_seq context_mode last_diff_hash remote_host \
         remote_child_id remote_computer report_turn",
    ),
    ("session_steers", "session_id seq saw_step_done"),
    ("session_told_projects", "session_id seq folders"),
    ("session_untold", "session_id text before_waits"),
    (
        "sessions",
        "id public_id title state says updated_ms items agent_session settled next request turns changes handed \
         attached chosen held agent since_ms archived agent_choice hops created_ms tasks ci ci_folder ci_told \
         asked forks pr_watch allowed paused agents asked_by settled_turns role_meta role_hooks_muted pinned \
         context_usage draft recovery stall_warning prepare_failure git_work title_settled schedule_meta \
         started_by team_meta",
    ),
    ("settings", "key value"),
    ("step_commands_fts", "text"),
    ("step_edits", "place name"),
    ("step_failures", "place at_ms call itself"),
    ("step_failures_fts", "text"),
    ("team_allowed_agents", "root_session_id agent_id"),
    (
        "team_members",
        "root_session_id member_key parent_session_id member_session_id remote_host remote_session_id \
         remote_computer remote_title remote_agent_id remote_agent_name remote_model remote_effort remote_branch \
         remote_state remote_activity remote_tasks remote_request_title remote_sync_seq last_seen_seq created_ms \
         updated_ms",
    ),
    ("team_posts", "root_session_id seq author author_title mentions_json body at_ms"),
    ("team_task_reviewers", "root_session_id task_id reviewer"),
    ("team_tasks", "root_session_id id title details status owner after_json added_by updated_ms"),
    ("teams", "root_session_id root_seen_seq auto_wakes planned created_ms updated_ms"),
    ("turns", "session_id turn position name path before after files branch head said shown"),
];

/// What else there is, and of which kind.
const OTHERS: &[(&str, &str)] = &[
    ("canvas_events_by_canvas", "index"),
    ("claims_by_session", "index"),
    ("claims_end_with_the_turn", "trigger"),
    ("inherited_pictures_by_owner", "index"),
    ("items_by_kind", "index"),
    ("moving", "view"),
    ("plugin_webhook_queue_due", "index"),
    ("plugin_webhook_seen_age", "index"),
    ("reading_steps", "index"),
    ("schedule_runs_by_schedule", "index"),
    ("schedule_runs_by_session", "index"),
    ("session_github_links_by_repo", "index"),
    ("session_plugin_links_by_plugin", "index"),
    ("session_projects_by_path", "index"),
    ("session_roles_by_child", "index"),
    ("sessions_by_beginning", "index"),
    ("sessions_by_last_move", "index"),
    ("sessions_by_public_id", "index"),
    ("sessions_by_settling", "index"),
    ("sessions_going", "index"),
    ("step_edits_by_name", "index"),
    ("team_members_by_session", "index"),
    ("turns_by_head", "index"),
    ("turns_by_path", "index"),
];

/// The names of what `store` has, each with what `of` says of it.
fn found(store: &Store, asked: &str) -> Vec<(String, String)> {
    let mut asked = store.db.prepare(asked).unwrap();
    asked.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

#[test]
fn a_store_has_all_it_needs_from_the_first_time_it_is_opened_and_keeps_it() {
    let (folder, mut store) = fresh("schema");
    let session = begun(&mut store, "Chart the tides").id;
    for opened in ["first", "again"] {
        if opened == "again" {
            drop(store);
            store = Store::open(&folder.join("state.sqlite")).unwrap();
        }
        let tables = found(
            &store,
            "SELECT name, (SELECT group_concat(name, ' ') FROM (SELECT name FROM pragma_table_info(kept.name) ORDER BY cid))
             FROM sqlite_master AS kept WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
                AND name NOT GLOB '*_fts_*' ORDER BY name",
        );
        let others = found(
            &store,
            "SELECT name, type FROM sqlite_master WHERE type != 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        );
        let named = |kept: &[(&str, &str)]| -> Vec<(String, String)> {
            kept.iter().map(|(name, of)| ((*name).to_owned(), (*of).to_owned())).collect()
        };
        assert_eq!(tables, named(TABLES), "{opened}");
        assert_eq!(others, named(OTHERS), "{opened}");
    }
    assert_eq!(store.summary(&session).unwrap().unwrap().title, "Chart the tides");
    let twice = "INSERT INTO sessions (public_id, title, state, says, updated_ms) SELECT public_id, '', '', '', 0 FROM sessions";
    assert!(store.db.execute(twice, []).is_err(), "an id is one session's");

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}
