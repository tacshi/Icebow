use std::sync::Mutex;

use icebow_proto::{CheckRollup, ForgeKind, ForgeRemote, GitHubKind, MergeMethod, ReviewDecision, ReviewVerdict};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::*;
use crate::files::{
    forge::{BitbucketProvider, ForgeConnectors, ForgeCtx, ForgeProvider, ForgeRegistry},
    github::ListQuery,
};

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn init_repo(dir: &Path, remote_url: &str) {
    std::fs::create_dir_all(dir).unwrap();
    for args in [&["init", "--quiet"][..], &["remote", "add", "origin", remote_url][..]] {
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
}

pub(super) type MockRoutes = Arc<Mutex<Vec<(String, String, u16, String)>>>;
pub(super) type SeenRequests = Arc<Mutex<Vec<(String, String, String)>>>;

/// A request with all of its body, which may come after its head.
async fn whole_request(sock: &mut TcpStream) -> String {
    let mut got = Vec::new();
    loop {
        let came = sock.read_buf(&mut got).await.unwrap_or(0);
        let text = String::from_utf8_lossy(&got);
        let is_whole = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
            let length = head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok())?
            });
            body.len() >= length.unwrap_or(0)
        });
        if came == 0 || is_whole {
            return text.into_owned();
        }
    }
}

pub(super) async fn spawn_mock_bb(routes: MockRoutes, seen: SeenRequests) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let routes = routes.clone();
            let seen = seen.clone();
            tokio::spawn(async move {
                let req = whole_request(&mut sock).await;
                let first = req.lines().next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let path = parts.next().unwrap_or("").to_owned();
                let body = req.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default();
                seen.lock().unwrap().push((method.clone(), path.clone(), body));
                let matched = routes
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(m, p, _, _)| m == &method && p == &path)
                    .map(|(_, _, status, body)| (*status, body.clone()));
                let (status, resp_body) = matched.unwrap_or((404, r#"{"error":{"message":"Not Found"}}"#.to_owned()));
                let raw = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = sock.write_all(raw.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

fn minimal_forge_manifest(id: &str, host: &str, auth_provider: &str, extra_flags: &str) -> String {
    format!(
        r#"{{
  "id": "{id}",
  "name": "Test Forge {id}",
  "version": "0.1.0",
  "tier": "subprocess",
  "runtime": {{ "command": ["node", "server.mjs"], "persistent": true }},
  "inject": ["forge", "auth"],
  "permissions": {{ "network": ["*"], "filesystem": "none", "auth": ["cred"] }},
  "auth": [{{ "id": "cred", "provider": "{auth_provider}", "label": "Test Cred" }}],
  "forges": [{{
    "id": "{id}",
    "name": "Test Forge",
    "pr_term": "PR",
    "host": "{host}",
    "auth": "cred",
    "git_username": "icebow-git",
    "remotes": ["https://{host}/{{repo}}"],
    "urls": {{ "pull": "https://{host}/{{repo}}/pull-requests/{{number}}" }},
    "capabilities": {{ "drafts": true, "review_threads": true, "delete_remote_branch": true }}
  }}]{extra_flags}
}}"#
    )
}

#[test]
fn manifest_enforces_forge_invariants_and_no_borrowed_signins() {
    let dir = std::env::temp_dir().join(format!("icebow-forge-manifest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Valid custom provider forge loads cleanly.
    write_file(&dir.join(MANIFEST_FILE), &minimal_forge_manifest("custom-forge", "code.example", "my-custom", ""));
    let loaded = PluginManifest::load(&dir).unwrap();
    assert_eq!(loaded.forges.len(), 1);
    assert_eq!(loaded.declared_forge_summaries()[0].host, "code.example");

    // Fixed allowed pair: microsoft + dev.azure.com is permitted.
    write_file(&dir.join(MANIFEST_FILE), &minimal_forge_manifest("az-ms", "dev.azure.com", "microsoft", ""));
    assert!(PluginManifest::load(&dir).is_ok());

    // Borrowed built-in sign-in for another host is rejected.
    write_file(&dir.join(MANIFEST_FILE), &minimal_forge_manifest("phish", "evil.example", "github", ""));
    assert!(PluginManifest::load(&dir).is_err(), "borrowing github sign-in for evil.example must fail");
    write_file(&dir.join(MANIFEST_FILE), &minimal_forge_manifest("phish-ms", "evil.example", "microsoft", ""));
    assert!(PluginManifest::load(&dir).is_err(), "borrowing microsoft sign-in for evil.example must fail");

    // Claiming a built-in host is rejected.
    for builtin_host in ["github.com", "gitlab.com", "codeberg.org", "bitbucket.org"] {
        write_file(&dir.join(MANIFEST_FILE), &minimal_forge_manifest("claim", builtin_host, "custom-auth", ""));
        assert!(PluginManifest::load(&dir).is_err(), "claiming {builtin_host} must fail");
    }

    // Missing persistent: true or forge inject is rejected.
    let non_persistent = minimal_forge_manifest("np", "code.example", "custom-auth", "")
        .replace(r#""persistent": true"#, r#""persistent": false"#);
    write_file(&dir.join(MANIFEST_FILE), &non_persistent);
    assert!(PluginManifest::load(&dir).is_err());

    let no_inject =
        minimal_forge_manifest("ni", "code.example", "custom-auth", "").replace(r#"["forge", "auth"]"#, r#"["auth"]"#);
    write_file(&dir.join(MANIFEST_FILE), &no_inject);
    assert!(PluginManifest::load(&dir).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn plugin_manager_refuses_host_conflicts_and_resolves_git_credential_without_spawning() {
    let home = std::env::temp_dir().join(format!("icebow-forge-conflict-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let connectors = HostConnectors::open(&home).unwrap();
    let forges = ForgeConnectors::open(&home).unwrap();
    forges.set(ForgeKind::Gitea, "taken.example", Some("tok-1"), Some("ada")).unwrap();

    let mgr = PluginManager::open(&home, Arc::new(FakeBridge::default()), shared, connectors.clone()).unwrap();
    mgr.attach_forges(forges);

    let p1 = home.join("src-p1");
    write_file(&p1.join(MANIFEST_FILE), &minimal_forge_manifest("forge-one", "taken.example", "custom-a", ""));
    write_file(&p1.join("server.mjs"), "// never spawned");
    assert!(mgr.add_from_dir(&p1).await.is_err(), "claiming connected self-hosted forge must be refused");

    let p2 = home.join("src-p2");
    write_file(&p2.join(MANIFEST_FILE), &minimal_forge_manifest("forge-two", "own.example", "custom-b", ""));
    write_file(&p2.join("server.mjs"), "process.exit(0);");
    let summary = mgr.add_from_dir(&p2).await.unwrap();
    assert_eq!(summary.forges.len(), 1);
    assert_eq!(summary.forges[0].host, "own.example");

    // Second plugin claiming the same host as an enabled plugin is refused.
    let p3 = home.join("src-p3");
    write_file(&p3.join(MANIFEST_FILE), &minimal_forge_manifest("forge-three", "own.example", "custom-c", ""));
    write_file(&p3.join("server.mjs"), "process.exit(0);");
    assert!(mgr.add_from_dir(&p3).await.is_err(), "claiming another enabled plugin's host must be refused");

    // Install approval card names host, git credentials, and comment trust authority.
    let staged = extensions::stage_plugin_proposal(
        &PluginProposal {
            action: PluginProposalAction::Save,
            id: "forge-two".into(),
            source_dir: Some(p2.to_string_lossy().into_owned()),
            files: BTreeMap::new(),
            summary: "Add custom forge".into(),
        },
        std::slice::from_ref(&p2),
        &home.join("plugins"),
        false,
    )
    .unwrap();
    let req = build_plugin_save_request(&staged, None, "Add custom forge");
    let what = req.what.as_deref().unwrap_or_default();
    assert!(what.contains("own.example"), "{what}");
    assert!(what.contains("Git credentials"), "{what}");
    assert!(what.contains("PR Watch"), "{what}");

    // Git credential lookup reads manifest on disk without starting any subprocess.
    assert_eq!(
        enabled_plugin_forge_for_host(&home, "own.example"),
        Some(("custom-b".to_owned(), "icebow-git".to_owned(), Vec::new()))
    );
    assert_eq!(enabled_plugin_forge_for_host(&home, "other.example"), None);

    // Nor does it write anything: it runs beside the host, whose file this is.
    let state = home.join("plugins/state.json");
    let kept = std::fs::read(&state).unwrap();
    std::fs::write(&state, "{").unwrap();
    assert_eq!(enabled_plugin_forge_for_host(&home, "own.example"), None, "nobody can say that it is on");
    assert_eq!(std::fs::read(&state).unwrap(), b"{");
    std::fs::write(&state, kept).unwrap();

    // Disabling the plugin removes it from git credential lookup and frees the host.
    mgr.set_enabled("forge-two", false).await.unwrap();
    assert_eq!(enabled_plugin_forge_for_host(&home, "own.example"), None);
    mgr.add_from_dir(&p3).await.unwrap();
    assert!(
        mgr.set_enabled("forge-two", true).await.is_err(),
        "re-enabling forge-two while forge-three holds own.example must be refused"
    );

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&home);
}

/// Test-only Bitbucket plugin speaking `icebow-plugin/1` `plugin.forge` against the same mock
/// Bitbucket server as the built-in `BitbucketProvider` tests, verifying conformance side by side.
const TEST_BITBUCKET_PLUGIN_JS: &str = r#"
import { createInterface } from 'node:readline';

const API_BASE = (process.env.MOCK_BB_BASE || '').replace(/\/+$/, '') + '/2.0';
let nextId = 1;
const pending = new Map();

function send(msg) {
  process.stdout.write(JSON.stringify(msg) + '\n');
}

function callHost(method, params) {
  return new Promise((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve, reject });
    send({ jsonrpc: '2.0', id, method, params });
  });
}

async function getToken() {
  const res = await callHost('auth.get_token', { auth_id: 'bb-test' });
  return res.access_token;
}

async function apiJson(method, path, body) {
  const token = await getToken();
  const headers = { Authorization: `Bearer ${token}`, Accept: 'application/json' };
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const resp = await fetch(API_BASE + path, {
    method,
    headers,
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const text = await resp.text();
  if (!resp.ok) {
    let msg = `Bitbucket HTTP ${resp.status}`;
    try { msg = JSON.parse(text)?.error?.message || msg; } catch {}
    throw new Error(msg);
  }
  return text.trim() ? JSON.parse(text) : null;
}

async function apiText(path) {
  const token = await getToken();
  const resp = await fetch(API_BASE + path, { headers: { Authorization: `Bearer ${token}` } });
  const text = await resp.text();
  if (!resp.ok) throw new Error(`Bitbucket HTTP ${resp.status}`);
  return text;
}

function userName(u) {
  return u?.nickname || u?.username || u?.display_name || '';
}

function parseIsoMs(raw) {
  const ms = raw ? Date.parse(raw) : NaN;
  return Number.isFinite(ms) && ms > 0 ? ms : 0;
}

function normalizeState(raw) {
  const up = String(raw || 'OPEN').toUpperCase();
  if (up === 'OPEN' || up === 'NEW') return 'open';
  if (up === 'MERGED') return 'merged';
  return 'closed';
}

function reviewDecision(pr) {
  const parts = Array.isArray(pr.participants) ? pr.participants : [];
  if (parts.some((p) => p.state === 'changes_requested')) return 'changes_requested';
  if (parts.some((p) => p.approved)) return 'approved';
  return 'none';
}

function rewriteHost(url, host) {
  return String(url || '').replace('https://bitbucket.org', `https://${host}`);
}

function parsePullSummary(pr, host, repo) {
  const srcRepo = pr?.source?.repository?.full_name || '';
  const dstRepo = pr?.destination?.repository?.full_name || '';
  return {
    number: pr.id,
    title: pr.title || '',
    url: rewriteHost(pr?.links?.html?.href || '', host),
    state: normalizeState(pr.state),
    repo,
    author: userName(pr.author),
    draft: Boolean(pr.draft),
    fork: Boolean(srcRepo && dstRepo && srcRepo.toLowerCase() !== dstRepo.toLowerCase()),
    head_branch: pr?.source?.branch?.name || '',
    base_branch: pr?.destination?.branch?.name || '',
    head_sha: pr?.source?.commit?.hash || '',
    mergeable: 'unknown',
    review_decision: reviewDecision(pr),
    checks: 'none',
    comment_count: pr.comment_count || 0,
    updated_ms: parseIsoMs(pr.updated_on),
  };
}

async function handleForge({ op, host, repo, params }) {
  if (op === 'repos.list') {
    const spaces = await apiJson('GET', '/user/workspaces?pagelen=100&page=1');
    const query = (params.query || '').trim();
    const limit = params.limit || 20;
    const filter = query ? `&q=${encodeURIComponent(`name ~ "${query}"`)}` : '';
    const out = [];
    for (const s of spaces.values || []) {
      const slug = s?.workspace?.slug;
      if (!slug) continue;
      const list = await apiJson('GET', `/repositories/${encodeURIComponent(slug)}?role=member&sort=-updated_on${filter}&pagelen=${limit}`);
      for (const r of list.values || []) {
        out.push({
          full_name: r.full_name,
          description: r.description || '',
          private: Boolean(r.is_private),
          archived: false,
          default_branch: r?.mainbranch?.name || '',
          html_url: rewriteHost(r?.links?.html?.href || '', host),
          updated_ms: parseIsoMs(r.updated_on),
        });
      }
    }
    out.sort((a, b) => b.updated_ms - a.updated_ms);
    return { repos: out.slice(0, limit) };
  }

  const [ws, slug] = String(repo || '').split('/');
  if (op === 'pulls.list') {
    const state = params.state || 'open';
    const stateQs = state === 'all' ? 'state=OPEN&state=MERGED&state=DECLINED' : state === 'merged' ? 'state=MERGED' : state === 'closed' ? 'state=DECLINED' : 'state=OPEN';
    const limit = Math.min(params.limit || 30, 50);
    const list = await apiJson('GET', `/repositories/${ws}/${slug}/pullrequests?${stateQs}&pagelen=${limit}`);
    return { pulls: (list.values || []).map((pr) => parsePullSummary(pr, host, repo)) };
  }

  if (op === 'pulls.get') {
    const num = params.number;
    const pr = await apiJson('GET', `/repositories/${ws}/${slug}/pullrequests/${num}`);
    const statuses = (await apiJson('GET', `/repositories/${ws}/${slug}/pullrequests/${num}/statuses?pagelen=100&page=1`))?.values || [];
    const rawComments = (await apiJson('GET', `/repositories/${ws}/${slug}/pullrequests/${num}/comments?pagelen=100&page=1`))?.values || [];
    const viewerResp = await apiJson('GET', '/user');
    const viewer = userName(viewerResp);
    const checks = statuses.map((s) => ({
      name: s.name || s.key || '',
      status: s.state === 'SUCCESSFUL' || s.state === 'FAILED' || s.state === 'STOPPED' ? 'completed' : 'in_progress',
      conclusion: s.state === 'SUCCESSFUL' ? 'success' : s.state === 'FAILED' ? 'failure' : s.state === 'STOPPED' ? 'cancelled' : '',
      url: rewriteHost(s.url || '', host),
      required: false,
      awaiting_approval: false,
    }));
    const trustCache = new Map();
    async function isTrusted(accountId) {
      if (!accountId) return false;
      if (trustCache.has(accountId)) return trustCache.get(accountId);
      const q = encodeURIComponent(`user.account_id="${accountId}"`);
      try {
        const members = await apiJson('GET', `/workspaces/${ws}/members?q=${q}`);
        const ok = (members.values || []).some((m) => m?.user?.account_id === accountId);
        trustCache.set(accountId, ok);
        return ok;
      } catch {
        trustCache.set(accountId, false);
        return false;
      }
    }
    const threads = [];
    const comments = [];
    for (const c of rawComments) {
      if (c.deleted) continue;
      const trusted = await isTrusted(c?.user?.account_id);
      const item = {
        id: String(c.id),
        author: userName(c.user),
        body: c?.content?.raw || '',
        updated_ms: parseIsoMs(c.updated_on),
        trusted,
      };
      if (c.inline) {
        threads.push({
          id: item.id,
          path: c.inline.path || '',
          line: c.inline.to ?? c.inline.from ?? null,
          author: item.author,
          body: item.body,
          resolved: Boolean(c.resolution),
          updated_ms: item.updated_ms,
          trusted,
          comments: [item],
        });
      } else {
        comments.push(item);
      }
    }
    const summary = parsePullSummary(pr, host, repo);
    summary.comment_count = comments.length + threads.filter((t) => !t.resolved).length;
    return {
      summary,
      body: pr.description || '',
      checks,
      threads,
      comments,
      viewer,
      allowed_merge_methods: ['squash', 'merge', 'rebase'],
    };
  }

  if (op === 'pulls.diff') {
    const diff = await apiText(`/repositories/${ws}/${slug}/pullrequests/${params.number}/diff`);
    return { diff };
  }

  if (op === 'pulls.merge') {
    const strategy = params.method === 'merge' ? 'merge_commit' : params.method === 'rebase' ? 'fast_forward' : 'squash';
    const merged = await apiJson('POST', `/repositories/${ws}/${slug}/pullrequests/${params.number}/merge`, { merge_strategy: strategy });
    return { head_sha: merged?.source?.commit?.hash || '' };
  }

  if (op === 'pulls.review') {
    if (params.verdict === 'approve') {
      await apiJson('POST', `/repositories/${ws}/${slug}/pullrequests/${params.number}/approve`);
    } else if (params.verdict === 'request_changes') {
      await apiJson('POST', `/repositories/${ws}/${slug}/pullrequests/${params.number}/request-changes`);
    }
    return {};
  }

  if (op === 'comments.post') {
    const res = params.kind === 'issue' ? 'issues' : 'pullrequests';
    await apiJson('POST', `/repositories/${ws}/${slug}/${res}/${params.number}/comments`, { content: { raw: params.body } });
    return {};
  }

  if (op === 'branches.delete') {
    await apiJson('DELETE', `/repositories/${ws}/${slug}/refs/branches/${encodeURIComponent(params.branch)}`);
    return {};
  }

  throw new Error(`Unsupported forge op: ${op}`);
}

const rl = createInterface({ input: process.stdin });
rl.on('line', async (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  let msg;
  try { msg = JSON.parse(trimmed); } catch { return; }
  if (msg.method) {
    try {
      let result = {};
      if (msg.method === 'plugin.initialize') result = { ready: true };
      else if (msg.method === 'plugin.shutdown') { send({ jsonrpc: '2.0', id: msg.id, result: {} }); process.exit(0); }
      else if (msg.method === 'plugin.forge') result = await handleForge(msg.params || {});
      send({ jsonrpc: '2.0', id: msg.id, result });
    } catch (err) {
      send({ jsonrpc: '2.0', id: msg.id, error: { code: -32000, message: err?.message || String(err) } });
    }
  } else if (msg.id && pending.has(msg.id)) {
    const p = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) p.reject(new Error(msg.error.message || 'host error'));
    else p.resolve(msg.result);
  }
});
"#;

#[tokio::test]
async fn bitbucket_plugin_conformance_matches_builtin_provider_against_mock_server() {
    let home = std::env::temp_dir().join(format!("icebow-bb-conformance-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let bb_repo = home.join("repo-builtin");
    let plug_repo = home.join("repo-plugin");
    init_repo(&bb_repo, "https://bitbucket.org/acme/web.git");
    init_repo(&plug_repo, "https://bitbucket.test/acme/web.git");

    let pr_json = json!({
        "id": 33,
        "title": "Add Bitbucket adapter",
        "description": "Cloud REST 2.0.",
        "state": "OPEN",
        "draft": false,
        "comment_count": 2,
        "updated_on": "2026-04-12T10:20:30+00:00",
        "links": { "html": { "href": "https://bitbucket.org/acme/web/pull-requests/33" } },
        "author": { "nickname": "ada", "account_id": "acc-1" },
        "source": { "branch": { "name": "feat/bb" }, "commit": { "hash": "babe5678cafe" }, "repository": { "full_name": "acme/web" } },
        "destination": { "branch": { "name": "main" }, "repository": { "full_name": "acme/web" } },
        "participants": [{ "approved": true, "state": "approved" }]
    })
    .to_string();
    let diff_body = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1,2 @@\n fn a() {}\n+fn b() {}\n";

    let routes = Arc::new(Mutex::new(vec![
        (
            "GET".into(),
            "/2.0/user/workspaces?pagelen=100&page=1".into(),
            200,
            json!({ "values": [{ "workspace": { "slug": "acme" } }] }).to_string(),
        ),
        (
            "GET".into(),
            "/2.0/repositories/acme?role=member&sort=-updated_on&pagelen=20".into(),
            200,
            json!({ "values": [{ "full_name": "acme/web", "is_private": true, "updated_on": "2026-04-12T10:20:30Z", "mainbranch": { "name": "main" }, "links": { "html": { "href": "https://bitbucket.org/acme/web" } } }] }).to_string(),
        ),
        (
            "GET".into(),
            "/2.0/repositories/acme/web/pullrequests?state=OPEN&pagelen=30".into(),
            200,
            format!(r#"{{"values":[{pr_json}]}}"#),
        ),
        ("GET".into(), "/2.0/repositories/acme/web/pullrequests/33".into(), 200, pr_json.clone()),
        (
            "GET".into(),
            "/2.0/repositories/acme/web/pullrequests/33/statuses?pagelen=100&page=1".into(),
            200,
            json!({ "values": [{ "name": "pipelines", "state": "SUCCESSFUL", "url": "https://bitbucket.org/acme/web/pipelines/1" }] }).to_string(),
        ),
        (
            "GET".into(),
            "/2.0/repositories/acme/web/pullrequests/33/comments?pagelen=100&page=1".into(),
            200,
            json!({
                "values": [
                    {
                        "id": 501,
                        "deleted": false,
                        "content": { "raw": "Nice patch" },
                        "updated_on": "2026-04-12T10:22:00Z",
                        "user": { "nickname": "teammate", "account_id": "acc-member" },
                        "inline": { "path": "src/main.rs", "to": 14 }
                    },
                    {
                        "id": 502,
                        "deleted": false,
                        "content": { "raw": "Stranger comment" },
                        "updated_on": "2026-04-12T10:23:00Z",
                        "user": { "nickname": "stranger", "account_id": "acc-stranger" }
                    }
                ]
            })
            .to_string(),
        ),
        ("GET".into(), "/2.0/repositories/acme/web/pullrequests/33/diff".into(), 200, diff_body.to_owned()),
        ("GET".into(), "/2.0/user".into(), 200, r#"{"nickname":"ada"}"#.into()),
        (
            "GET".into(),
            "/2.0/workspaces/acme/members?q=user.account_id%3D%22acc-member%22".into(),
            200,
            r#"{"values":[{"user":{"account_id":"acc-member"}}]}"#.into(),
        ),
        (
            "GET".into(),
            "/2.0/workspaces/acme/members?q=user.account_id%3D%22acc-stranger%22".into(),
            200,
            r#"{"values":[{"user":{"account_id":"acc-member"}}]}"#.into(),
        ),
        (
            "POST".into(),
            "/2.0/repositories/acme/web/pullrequests/33/merge".into(),
            200,
            r#"{"id":33,"state":"MERGED","source":{"commit":{"hash":"babe5678cafe"}}}"#.into(),
        ),
        ("POST".into(), "/2.0/repositories/acme/web/pullrequests/33/approve".into(), 200, r#"{"approved":true}"#.into()),
        ("POST".into(), "/2.0/repositories/acme/web/pullrequests/33/comments".into(), 200, r#"{"id":999}"#.into()),
        ("DELETE".into(), "/2.0/repositories/acme/web/refs/branches/feat%2Fbb".into(), 204, String::new()),
    ]));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = spawn_mock_bb(routes, seen).await;

    let forges = ForgeConnectors::open(&home).unwrap();
    forges.set(ForgeKind::Bitbucket, "bitbucket.org", Some("bb-token"), Some("ada")).unwrap();
    let builtin = BitbucketProvider::with_api_base(forges.clone(), base.clone());

    let shared = Shared::open(&home).unwrap();
    let connectors = HostConnectors::open(&home).unwrap();
    connectors.add_key("bb-test", "bb-token", Some("ada")).unwrap();
    let mgr = PluginManager::open(&home, Arc::new(FakeBridge::default()), shared, connectors).unwrap();
    mgr.attach_forges(forges.clone());

    let plugin_src = home.join("bb-plugin-src");
    write_file(
        &plugin_src.join(MANIFEST_FILE),
        &format!(
            r#"{{
  "id": "bb-conformance",
  "name": "Bitbucket Conformance",
  "version": "0.1.0",
  "tier": "subprocess",
  "runtime": {{ "command": ["node", "server.mjs"], "persistent": true, "env": {{ "MOCK_BB_BASE": "{base}" }} }},
  "inject": ["forge", "auth"],
  "permissions": {{ "network": ["*"], "filesystem": "none", "auth": ["bb-test"] }},
  "auth": [{{ "id": "bb-test", "provider": "bb-test", "label": "Bitbucket Test" }}],
  "forges": [{{
    "id": "bb-test",
    "name": "Bitbucket Test",
    "pr_term": "PR",
    "host": "bitbucket.test",
    "auth": "bb-test",
    "git_username": "x-token-auth",
    "remotes": ["https://bitbucket.test/{{repo}}", "git@bitbucket.test:{{repo}}"],
    "urls": {{ "pull": "https://bitbucket.test/{{repo}}/pull-requests/{{number}}" }},
    "capabilities": {{ "drafts": true, "review_threads": true, "delete_remote_branch": true }}
  }}]
}}"#
        ),
    );
    write_file(&plugin_src.join("server.mjs"), TEST_BITBUCKET_PLUGIN_JS);
    mgr.add_from_dir(&plugin_src).await.unwrap();

    let registry = ForgeRegistry::new(forges);
    registry.attach_plugin_bridge(mgr.clone());

    // Connected plugin forge appears in registry.
    let connected = registry.connected_plugin_forges();
    assert_eq!(connected.len(), 1);
    assert_eq!(connected[0].kind, ForgeKind::Plugin);
    assert_eq!(connected[0].host, "bitbucket.test");
    assert_eq!(connected[0].account, "ada");

    // Remote and URL parsing route to ForgeKind::Plugin.
    assert_eq!(
        registry.parse_remote_url("git@bitbucket.test:acme/web.git"),
        Some(ForgeRemote { kind: ForgeKind::Plugin, host: "bitbucket.test".into(), repo: "acme/web".into() })
    );
    assert_eq!(
        registry.parse_item_url_remote("https://bitbucket.test/acme/web/pull-requests/33"),
        Some((
            ForgeRemote { kind: ForgeKind::Plugin, host: "bitbucket.test".into(), repo: "acme/web".into() },
            GitHubKind::PullRequest,
            33,
        ))
    );

    // 1. Repos
    let bb_repos = builtin
        .list_repos(
            ForgeCtx::at(
                &home,
                &ForgeRemote { kind: ForgeKind::Bitbucket, host: "bitbucket.org".into(), repo: String::new() },
            ),
            "",
            20,
        )
        .await
        .unwrap();
    let pl_repos = registry
        .list_repos(
            ForgeCtx::at(
                &home,
                &ForgeRemote { kind: ForgeKind::Plugin, host: "bitbucket.test".into(), repo: String::new() },
            ),
            "",
            20,
        )
        .await
        .unwrap();
    assert_eq!(bb_repos.len(), pl_repos.len());
    assert_eq!(pl_repos[0].kind, ForgeKind::Plugin);
    assert_eq!(pl_repos[0].full_name, bb_repos[0].full_name);

    // 2. Pulls list
    let bb_pulls = builtin.list_pulls(ForgeCtx::of(&bb_repo), ListQuery::open(30)).await.unwrap();
    let pl_pulls = registry.list_pulls(ForgeCtx::of(&plug_repo), ListQuery::open(30)).await.unwrap();
    assert_eq!(pl_pulls.len(), bb_pulls.len());
    assert_eq!(pl_pulls[0].forge, ForgeKind::Plugin);
    assert_eq!(pl_pulls[0].title, bb_pulls[0].title);
    assert_eq!(pl_pulls[0].head_sha, bb_pulls[0].head_sha);
    assert_eq!(pl_pulls[0].review_decision, ReviewDecision::Approved);

    // 3. Pull detail
    let (bb_detail, _) = builtin.pull(ForgeCtx::of(&bb_repo), 33).await.unwrap();
    let (pl_detail, _) = registry.pull(ForgeCtx::of(&plug_repo), 33).await.unwrap();
    assert_eq!(pl_detail.summary.checks, CheckRollup::Passed);
    assert_eq!(pl_detail.summary.checks, bb_detail.summary.checks);
    assert_eq!(pl_detail.threads.len(), bb_detail.threads.len());
    assert_eq!(pl_detail.threads[0].path, bb_detail.threads[0].path);
    assert_eq!(pl_detail.comments.len(), bb_detail.comments.len());
    assert!(pl_detail.capabilities.declared);
    assert!(!pl_detail.capabilities.expected_head_sha_merge);

    // 4. Diff files
    let (bb_sha, bb_files) = builtin.pull_files(&bb_repo, 33, "babe5678cafe").await.unwrap();
    let (pl_sha, pl_files) = registry.pull_files(&plug_repo, 33, "babe5678cafe").await.unwrap();
    assert_eq!(pl_sha, bb_sha);
    assert_eq!(pl_files, bb_files);

    // 5. PR Watch snapshot + comment trust
    let bb_snap = builtin.pr_watch_snapshot(ForgeCtx::of(&bb_repo), 33).await.unwrap();
    let pl_snap = registry.pr_watch_snapshot(ForgeCtx::of(&plug_repo), 33).await.unwrap();
    assert_eq!(pl_snap.state, bb_snap.state);
    assert_eq!(pl_snap.viewer, bb_snap.viewer);
    assert!(pl_snap.remarks.iter().find(|r| r.author == "teammate").unwrap().trusted_for_auto_wake());
    assert!(!pl_snap.remarks.iter().find(|r| r.author == "stranger").unwrap().trusted_for_auto_wake());

    // 6. Issues unsupported -> empty list (no breaker trip!)
    let issues = registry.list_issues(ForgeCtx::of(&plug_repo), ListQuery::open(20)).await.unwrap();
    assert!(issues.is_empty());
    let scorecard = mgr.summary_of("bb-conformance").unwrap().scorecard;
    assert!(!scorecard.breaker_open, "application errors must not trip circuit breaker");

    // 7. Merge SHA guard + merge + review + comment + delete_ref
    assert!(registry.merge_pr(&plug_repo, 33, "stale-sha", MergeMethod::Squash, "").await.is_err());
    let merged_sha = registry.merge_pr(&plug_repo, 33, "babe5678cafe", MergeMethod::Squash, "").await.unwrap();
    assert_eq!(merged_sha, "babe5678cafe");
    let rev_sha =
        registry.submit_review(&plug_repo, 33, ReviewVerdict::Approve, "", Some("babe5678cafe")).await.unwrap();
    assert_eq!(rev_sha, "babe5678cafe");
    registry.post_comment(&plug_repo, GitHubKind::PullRequest, 33, "LGTM").await.unwrap();
    registry.delete_ref(&plug_repo, "feat/bb").await.unwrap();

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn bundled_azure_devops_plugin_handles_three_segment_repos_git_diff_and_mutations() {
    let home = std::env::temp_dir().join(format!("icebow-ado-plugin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let repo_dir = home.join("ado-repo");
    init_repo(&repo_dir, "git@ssh.dev.azure.com:v3/acme/My%20Project/web-app.git");

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo_dir)
            .env("GIT_AUTHOR_NAME", "Ada")
            .env("GIT_AUTHOR_EMAIL", "ada@example.com")
            .env("GIT_COMMITTER_NAME", "Ada")
            .env("GIT_COMMITTER_EMAIL", "ada@example.com")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    std::fs::write(repo_dir.join("app.rs"), "fn main() {}\n").unwrap();
    git(&["add", "app.rs"]);
    git(&["commit", "-m", "base"]);
    let base_sha = git(&["rev-parse", "HEAD"]);
    std::fs::write(repo_dir.join("app.rs"), "fn main() {\n    println!(\"hi\");\n}\n").unwrap();
    git(&["add", "app.rs"]);
    git(&["commit", "-m", "head"]);
    let head_sha = git(&["rev-parse", "HEAD"]);

    let pr_obj = json!({
        "pullRequestId": 17,
        "title": "Add Azure DevOps plugin",
        "description": "End-to-end test",
        "status": "active",
        "isDraft": false,
        "mergeStatus": "succeeded",
        "creationDate": "2026-04-12T10:00:00Z",
        "sourceRefName": "refs/heads/feat/ado",
        "targetRefName": "refs/heads/main",
        "lastMergeSourceCommit": { "commitId": head_sha },
        "lastMergeTargetCommit": { "commitId": base_sha },
        "createdBy": { "id": "user-ada", "displayName": "Ada" },
        "reviewers": [{ "id": "user-bob", "displayName": "Bob", "vote": 10 }]
    });

    let routes = Arc::new(Mutex::new(vec![
        ("GET".into(), "/vssps/_apis/profile/profiles/me?api-version=7.1".into(), 401, String::new()),
        (
            "GET".into(),
            "/acme/_apis/git/repositories?api-version=7.1".into(),
            200,
            json!({
                "value": [{
                    "name": "web-app",
                    "defaultBranch": "refs/heads/main",
                    "project": { "name": "My Project", "visibility": "private", "lastUpdateTime": "2026-04-12T10:00:00Z" }
                }]
            })
            .to_string(),
        ),
        (
            "GET".into(),
            "/acme/My%20Project/_apis/git/repositories/web-app/pullrequests?searchCriteria.status=active&%24top=30&api-version=7.1".into(),
            200,
            json!({ "value": [pr_obj] }).to_string(),
        ),
        (
            "GET".into(),
            "/acme/My%20Project/_apis/git/repositories/web-app/pullrequests/17?api-version=7.1".into(),
            200,
            pr_obj.to_string(),
        ),
        (
            "GET".into(),
            "/acme/My%20Project/_apis/git/repositories/web-app/pullrequests/17/statuses?api-version=7.1".into(),
            200,
            json!({
                "value": [{
                    "state": "succeeded",
                    "context": { "genre": "ci", "name": "build" },
                    "targetUrl": "https://dev.azure.com/acme/My%20Project/_build/results?buildId=1"
                }]
            })
            .to_string(),
        ),
        (
            "GET".into(),
            "/acme/My%20Project/_apis/git/repositories/web-app/pullrequests/17/threads?api-version=7.1".into(),
            200,
            json!({
                "value": [
                    {
                        "id": 101,
                        "status": "active",
                        "threadContext": { "filePath": "/app.rs", "rightFileStart": { "line": 2 } },
                        "comments": [{
                            "id": 1,
                            "content": "Looks good!",
                            "commentType": "text",
                            "publishedDate": "2026-04-12T10:05:00Z",
                            "author": { "id": "user-bob", "displayName": "Bob" }
                        }]
                    },
                    {
                        "id": 102,
                        "status": "active",
                        "comments": [{
                            "id": 1,
                            "content": "Untrusted remark",
                            "commentType": "text",
                            "publishedDate": "2026-04-12T10:06:00Z",
                            "author": { "id": "user-stranger", "displayName": "Stranger" }
                        }]
                    }
                ]
            })
            .to_string(),
        ),
        (
            "GET".into(),
            "/acme/_apis/connectionData?api-version=7.1-preview.1".into(),
            200,
            json!({ "authenticatedUser": { "id": "user-ada", "providerDisplayName": "Ada" } }).to_string(),
        ),
        (
            "PATCH".into(),
            "/acme/My%20Project/_apis/git/repositories/web-app/pullrequests/17?api-version=7.1".into(),
            200,
            json!({ "pullRequestId": 17, "status": "completed", "lastMergeSourceCommit": { "commitId": head_sha } }).to_string(),
        ),
        (
            "PUT".into(),
            "/acme/My%20Project/_apis/git/repositories/web-app/pullrequests/17/reviewers/user-ada?api-version=7.1".into(),
            200,
            json!({ "id": "user-ada", "vote": 10 }).to_string(),
        ),
    ]));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mock_base = spawn_mock_bb(routes, seen.clone()).await;

    // Stage the bundled azure-devops plugin and point its API URL env var at our mock server.
    let staged = home.join("ado-plugin-src");
    builtin::stage("azure-devops", &staged).unwrap();
    let manifest_path = staged.join(MANIFEST_FILE);
    let mut manifest_json: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest_json["permissions"]["network"] = json!(["*"]);
    manifest_json["runtime"]["env"] =
        json!({ "AZURE_DEVOPS_API_URL": mock_base, "AZURE_DEVOPS_VSSPS_URL": format!("{mock_base}/vssps") });
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest_json).unwrap()).unwrap();

    let shared = Shared::open(&home).unwrap();
    let forges = ForgeConnectors::open(&home).unwrap();
    let connectors = HostConnectors::open(&home).unwrap();
    connectors.add_key("azure-devops", "ado-pat-token", Some("Ada")).unwrap();
    let mgr = PluginManager::open(&home, Arc::new(FakeBridge::default()), shared, connectors).unwrap();
    mgr.attach_forges(forges.clone());
    mgr.add_from_dir(&staged).await.unwrap();

    let registry = ForgeRegistry::new(forges);
    registry.attach_plugin_bridge(mgr.clone());

    let host_wide = ForgeRemote { kind: ForgeKind::Plugin, host: "dev.azure.com".into(), repo: String::new() };
    let err = registry.list_repos(ForgeCtx::at(&home, &host_wide), "", 20).await.unwrap_err();
    assert!(format!("{err:#}").contains("Enter your Azure DevOps organization"), "{err:#}");
    mgr.set_config("azure-devops", "organizations", json!("acme")).await.unwrap();

    assert_eq!(
        registry.detect_remote(&repo_dir),
        Some(ForgeRemote {
            kind: ForgeKind::Plugin,
            host: "dev.azure.com".into(),
            repo: "acme/My Project/web-app".into(),
        })
    );

    let repos = registry.list_repos(ForgeCtx::at(&home, &host_wide), "", 20).await.unwrap();
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0].full_name, "acme/My Project/web-app");

    let pulls = registry.list_pulls(ForgeCtx::of(&repo_dir), ListQuery::open(30)).await.unwrap();
    assert_eq!(pulls.len(), 1);
    assert_eq!(pulls[0].number, 17);
    assert_eq!(pulls[0].review_decision, ReviewDecision::Approved);

    let (detail, _) = registry.pull(ForgeCtx::of(&repo_dir), 17).await.unwrap();
    assert_eq!(detail.summary.checks, CheckRollup::Passed);
    assert_eq!(detail.threads.len(), 1);
    assert_eq!(detail.threads[0].path, "app.rs");
    assert_eq!(detail.threads[0].line, Some(2));
    assert!(detail.capabilities.declared);
    assert!(detail.capabilities.expected_head_sha_merge);

    let snap = registry.pr_watch_snapshot(ForgeCtx::of(&repo_dir), 17).await.unwrap();
    assert!(snap.remarks.iter().find(|r| r.author == "Bob").unwrap().trusted_for_auto_wake());
    assert!(!snap.remarks.iter().find(|r| r.author == "Stranger").unwrap().trusted_for_auto_wake());

    // Diff uses { base, head } -> host local git diff!
    let (diff_sha, files) = registry.pull_files(&repo_dir, 17, &head_sha).await.unwrap();
    assert_eq!(diff_sha, head_sha);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "app.rs");
    assert_eq!(files[0].additions, 3);

    // Review vote + merge with lastMergeSourceCommit guard.
    registry.submit_review(&repo_dir, 17, ReviewVerdict::Approve, "", Some(&head_sha)).await.unwrap();
    let merged_sha = registry.merge_pr(&repo_dir, 17, &head_sha, MergeMethod::Squash, "Tides (#17)").await.unwrap();
    assert_eq!(merged_sha, head_sha);
    let patch_body =
        seen.lock().unwrap().iter().find(|(m, p, _)| m == "PATCH" && p.contains("/pullrequests/17")).unwrap().2.clone();
    assert!(patch_body.contains(&head_sha), "{patch_body}");
    assert!(patch_body.contains("\"mergeStrategy\":\"squash\""), "{patch_body}");
    assert!(patch_body.contains("\"mergeCommitMessage\":\"Tides (#17)\""), "{patch_body}");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn azure_devops_stops_following_sign_in_redirect_and_reports_missing_organization() {
    let home = std::env::temp_dir().join(format!("icebow-ado-redirect-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();

    // Trap server simulating login.microsoftonline.com: must never receive any connection.
    let trap_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let trap_addr = trap_listener.local_addr().unwrap();
    let trap_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let trap_hits_srv = trap_hits.clone();
    let trap_srv = tokio::spawn(async move {
        while let Ok((mut sock, _)) = trap_listener.accept().await {
            trap_hits_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nLOGIN").await;
        }
    });

    // VSSPS mock responds with 302 Found redirecting to the sign-in trap server.
    let vssps_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let vssps_addr = vssps_listener.local_addr().unwrap();
    let vssps_srv = tokio::spawn(async move {
        while let Ok((mut sock, _)) = vssps_listener.accept().await {
            let _ = whole_request(&mut sock).await;
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{trap_addr}/common/oauth2/authorize\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let staged = home.join("ado-redirect-src");
    builtin::stage("azure-devops", &staged).unwrap();
    let manifest_path = staged.join(MANIFEST_FILE);
    let mut manifest_json: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest_json["permissions"]["network"] = json!(["*"]);
    manifest_json["runtime"]["env"] = json!({
        "AZURE_DEVOPS_API_URL": format!("http://{vssps_addr}"),
        "AZURE_DEVOPS_VSSPS_URL": format!("http://{vssps_addr}/vssps")
    });
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest_json).unwrap()).unwrap();

    let shared = Shared::open(&home).unwrap();
    let forges = ForgeConnectors::open(&home).unwrap();
    let connectors = HostConnectors::open(&home).unwrap();
    connectors.add_key("azure-devops", "ado-org-scoped-pat", Some("Ada")).unwrap();
    let mgr = PluginManager::open(&home, Arc::new(FakeBridge::default()), shared, connectors).unwrap();
    mgr.attach_forges(forges.clone());
    mgr.add_from_dir(&staged).await.unwrap();

    let registry = ForgeRegistry::new(forges);
    registry.attach_plugin_bridge(mgr.clone());
    let host_wide = ForgeRemote { kind: ForgeKind::Plugin, host: "dev.azure.com".into(), repo: String::new() };
    let err = registry.list_repos(ForgeCtx::at(&home, &host_wide), "", 20).await.unwrap_err();
    assert!(format!("{err:#}").contains("Enter your Azure DevOps organization"), "{err:#}");
    assert_eq!(
        trap_hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "azure-devops plugin must not follow 302 redirects to sign-in servers"
    );

    mgr.shutdown().await;
    vssps_srv.abort();
    trap_srv.abort();
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_plugin_still_waiting_for_approval_is_given_no_git_sign_in() {
    let home = std::env::temp_dir().join(format!("icebow-forge-staged-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let plugins = home.join("plugins");
    let proposal = PluginProposal {
        action: PluginProposalAction::Save,
        id: "forge-new".into(),
        source_dir: None,
        files: BTreeMap::from([
            (MANIFEST_FILE.into(), minimal_forge_manifest("forge-new", "new.example", "custom-b", "")),
            ("server.mjs".into(), "process.exit(0);".into()),
        ]),
        summary: "Add a forge".into(),
    };
    let staged = extensions::stage_plugin_proposal(&proposal, &[], &plugins, false).unwrap();
    assert!(staged.dir.join(MANIFEST_FILE).is_file());
    assert_eq!(enabled_plugin_forge_for_host(&home, "new.example"), None);
    let _ = std::fs::remove_dir_all(&home);
}
