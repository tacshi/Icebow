//! The Atlassian plugin, with the cloud and with a server of one's own.

use super::*;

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
