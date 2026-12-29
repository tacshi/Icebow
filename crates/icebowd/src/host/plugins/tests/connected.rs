//! Bundled plugins against stand-ins for the services they reach with a connected account.

use std::path::PathBuf;

use super::{
    forge::{SeenRequests, spawn_mock_bb},
    *,
};

/// A host with bundled plugins whose service answers at `base`, and what that service was asked.
struct Connected {
    tmp: PathBuf,
    base: String,
    seen: SeenRequests,
    conns: Arc<HostConnectors>,
    mgr: Arc<PluginManager>,
}

impl Connected {
    async fn open(name: &str, answers: Vec<(&str, &str, u16, Value)>) -> Connected {
        let tmp = std::env::temp_dir().join(format!("icebow-connected-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let routes = answers
            .into_iter()
            .map(|(method, path, status, body)| (method.to_owned(), path.to_owned(), status, body.to_string()))
            .collect();
        let seen = SeenRequests::default();
        let base = spawn_mock_bb(Arc::new(Mutex::new(routes)), seen.clone()).await;
        let conns = HostConnectors::open(&home).unwrap();
        let shared = Shared::open(&home).unwrap();
        let mgr = PluginManager::open(&home, Arc::new(FakeBridge::default()), shared, conns.clone()).unwrap();
        Connected { tmp, base, seen, conns, mgr }
    }

    /// Installs the bundled plugin `id`, with `env_key` pointing it at the stand-in.
    async fn install(&self, id: &str, env_key: &str) {
        let dir = self.tmp.join(id);
        builtin::stage(id, &dir).unwrap();
        let path = dir.join(MANIFEST_FILE);
        let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        manifest["runtime"]["env"] = json!({ env_key: self.base });
        std::fs::write(&path, manifest.to_string()).unwrap();
        self.mgr.add_from_dir(&dir).await.unwrap();
    }

    async fn call(&self, plugin: &str, tool: &str, args: Value) -> Result<String> {
        let said = self.mgr.call_tool(&SessionId("w-connected".into()), plugin, tool, args).await?;
        Ok(said["text"].as_str().unwrap_or_default().to_owned())
    }

    async fn close(self) {
        self.mgr.shutdown().await;
        let _ = std::fs::remove_dir_all(&self.tmp);
    }
}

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

#[tokio::test]
async fn atlassian_sign_in_reaches_the_chosen_site() {
    let host = Connected::open(
        "atlassian-oauth",
        vec![
            ("POST", "/token", 200, json!({ "access_token": "atl_live", "expires_in": 3600 })),
            (
                "GET",
                "/oauth/token/accessible-resources",
                200,
                json!([{ "id": "site-1", "url": "https://acme.atlassian.net", "name": "acme" }]),
            ),
            (
                "GET",
                "/ex/jira/site-1/rest/api/3/issue/ENG-42?fields=summary,status,priority,assignee,description",
                200,
                json!({ "key": "ENG-42", "fields": { "summary": "Rename connectors" } }),
            ),
            (
                "GET",
                "/ex/confluence/site-1/wiki/rest/api/content/search?cql=text%20~%20%22arch%22&limit=15",
                200,
                json!({ "results": [{ "id": "99", "title": "Architecture" }] }),
            ),
        ],
    )
    .await;
    let token_url = format!("{}/token", host.base);
    host.conns.configure_app("atlassian", "client", Some("secret"), None, Some(&token_url)).unwrap();
    let scopes = vec!["read:jira-work".into(), "search:confluence".into()];
    let started = host.conns.start_auth("atlassian", scopes, true, None).await.unwrap();
    host.conns.finish_auth(&started.state, "code", Some("ada@acme.com")).await.unwrap();
    host.install("atlassian", "ATLASSIAN_API_URL").await;

    let issue = host.call("atlassian", "get_issue", json!({ "issue_key": "ENG-42" })).await.unwrap();
    assert!(issue.contains("Rename connectors"), "{issue}");
    let pages = host.call("atlassian", "search_confluence", json!({ "query": "arch" })).await.unwrap();
    assert!(pages.contains("Architecture"), "{pages}");
    host.close().await;
}

#[tokio::test]
async fn atlassian_keys_reach_data_center_under_its_path_and_a_cloud_site_without_one() {
    let host = Connected::open(
        "atlassian-keys",
        vec![
            (
                "GET",
                "/jira/rest/api/2/search?jql=project%20%3D%20ENG&maxResults=20&fields=summary,status,priority,assignee",
                200,
                json!({ "issues": [{ "key": "ENG-7", "fields": { "summary": "On our own server" } }] }),
            ),
            (
                "GET",
                "/jira/rest/api/2/issue/ENG-7?fields=summary,status,priority,assignee,description",
                200,
                json!({ "key": "ENG-7", "fields": { "summary": "On our own server", "description": "Plain words" } }),
            ),
            ("POST", "/jira/rest/api/2/issue", 201, json!({ "key": "ENG-8" })),
            (
                "GET",
                "/rest/api/3/issue/ENG-42?fields=summary,status,priority,assignee,description",
                200,
                json!({ "key": "ENG-42", "fields": { "summary": "In the cloud" } }),
            ),
        ],
    )
    .await;
    let account = host.conns.add_key("atlassian", "dc_pat_only", Some("ada")).unwrap();
    // Makes the plugin take the stand-in, which has no HTTPS, for a site.
    host.install("atlassian", "ATLASSIAN_API_URL").await;
    host.mgr.set_config("atlassian", "site_url", json!(format!("{}/jira", host.base))).await.unwrap();

    let found = host.call("atlassian", "search_issues", json!({ "jql": "project = ENG" })).await.unwrap();
    assert!(found.contains("ENG-7: On our own server"), "{found}");
    let issue = host.call("atlassian", "get_issue", json!({ "issue_key": "ENG-7" })).await.unwrap();
    assert!(issue.contains("Plain words"), "{issue}");
    let asked = json!({ "project_key": "ENG", "summary": "New", "description": "Plain words" });
    let made = host.call("atlassian", "create_issue", asked).await.unwrap();
    assert!(made.contains("ENG-8"), "{made}");
    let sent = host.seen.lock().unwrap().iter().find(|(method, ..)| method == "POST").unwrap().2.clone();
    let sent: Value = serde_json::from_str(&sent).unwrap();
    assert_eq!(sent["fields"]["description"], json!("Plain words"), "version 2 takes text, not a document");

    host.conns.remove_account(&account.id).unwrap();
    host.conns.add_key("atlassian", "ada@acme.com:secret", Some("ada@acme.com")).unwrap();
    host.mgr.set_config("atlassian", "site_url", json!(format!("{}/wiki", host.base))).await.unwrap();
    let issue = host.call("atlassian", "get_issue", json!({ "issue_key": "ENG-42" })).await.unwrap();
    assert!(issue.contains("In the cloud"), "{issue}");
    host.close().await;
}
