//! Bundled plugins against stand-ins for the services they reach with a connected account.

mod atlassian;
mod discord;
mod figma;
mod slack;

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
        manifest["permissions"]["network"] = json!(["*"]);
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

/// Spawns a single-connection mock WebSocket server that runs `driver` over the accepted stream,
/// returning its `ws://127.0.0.1:<port>` URL.
pub(super) async fn spawn_mock_ws<F, Fut>(driver: F) -> String
where
    F: FnOnce(tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await
            && let Ok(ws) = tokio_tungstenite::accept_async(stream).await
        {
            driver(ws).await;
        }
    });
    format!("ws://{addr}")
}

/// Polls `seen` until at least `want` POST requests to `path` arrive (since hooks ACK immediately
/// and send replies asynchronously), returning their bodies.
pub(super) async fn wait_for_posts(seen: &SeenRequests, path: &str, want: usize) -> Vec<String> {
    for _ in 0..60 {
        let found: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, p, _)| m == "POST" && p == path)
            .map(|(_, _, body)| body.clone())
            .collect();
        if found.len() >= want {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    seen.lock().unwrap().iter().filter(|(m, p, _)| m == "POST" && p == path).map(|(_, _, body)| body.clone()).collect()
}

pub(super) type ScriptedRoute = (String, String, u16, String);
pub(super) type ScriptedResponses = Arc<Mutex<std::collections::VecDeque<ScriptedRoute>>>;

/// Mock HTTP server that supports scripted one-shot responses (e.g. HTTP 429) in front of steady
/// fallback routes.
pub(super) async fn spawn_scripted_http(
    scripted: ScriptedResponses,
    fallback: Vec<ScriptedRoute>,
    seen: SeenRequests,
) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let fallback = Arc::new(fallback);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let scripted = scripted.clone();
            let fallback = fallback.clone();
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                loop {
                    let n = sock.read_buf(&mut got).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&got);
                    let complete = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                        let len = head.lines().find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
                        });
                        body.len() >= len.unwrap_or(0)
                    });
                    if n == 0 || complete {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&got);
                let first = req.lines().next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let path = parts.next().unwrap_or("").to_owned();
                let body = req.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default();
                let (status, resp_body) = {
                    let mut q = scripted.lock().unwrap();
                    if let Some(pos) = q.iter().position(|(m, p, _, _)| m == &method && p == &path) {
                        let (_, _, s, b) = q.remove(pos).unwrap();
                        (s, b)
                    } else {
                        fallback
                            .iter()
                            .find(|(m, p, _, _)| m == &method && p == &path)
                            .map(|(_, _, s, b)| (*s, b.clone()))
                            .unwrap_or((404, r#"{"message":"Not Found"}"#.to_owned()))
                    }
                };
                if status != 429 {
                    seen.lock().unwrap().push((method, path, body));
                }
                let retry_hdr = if status == 429 { "Retry-After: 0.05\r\n" } else { "" };
                let raw = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\n{retry_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = sock.write_all(raw.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}
