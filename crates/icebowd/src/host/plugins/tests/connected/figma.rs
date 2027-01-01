//! The Figma plugin.

use super::*;

#[tokio::test]
async fn figma_lists_folders_and_still_takes_a_token_made_for_projects() {
    let refused = json!({ "status": 403, "err": "Invalid scope" });
    let host = Connected::open(
        "figma",
        vec![
            (
                "GET",
                "/v2/teams/1/folders",
                200,
                json!({ "name": "Design", "folders": [{ "id": "10", "name": "App" }] }),
            ),
            ("GET", "/v2/folders/10/files", 200, json!({ "name": "App", "files": [{ "key": "k1", "name": "Home" }] })),
            ("GET", "/v2/teams/2/folders", 403, refused.clone()),
            ("GET", "/v1/teams/2/projects", 200, json!({ "name": "Old", "projects": [{ "id": "20", "name": "Web" }] })),
            ("GET", "/v2/teams/3/folders", 403, refused.clone()),
            ("GET", "/v1/teams/3/projects", 403, json!({ "status": 403, "err": "former path" })),
        ],
    )
    .await;
    host.conns.add_key("figma", "figd_live", Some("ada@acme.com")).unwrap();
    host.install("figma", "FIGMA_API_URL").await;

    let folders = host.call("figma", "get_team_projects", json!({ "team_id": "1" })).await.unwrap();
    assert!(folders.contains("App (10)"), "{folders}");
    let files = host.call("figma", "get_project_files", json!({ "project_id": "10" })).await.unwrap();
    assert!(files.contains("Home (k1)"), "{files}");
    let former = host.call("figma", "get_team_projects", json!({ "team_id": "2" })).await.unwrap();
    assert!(former.contains("Web (20)"), "{former}");
    let err = host.call("figma", "get_team_projects", json!({ "team_id": "3" })).await.unwrap_err().to_string();
    assert!(err.contains("Invalid scope"), "told why the current path was refused: {err}");
    host.close().await;
}
