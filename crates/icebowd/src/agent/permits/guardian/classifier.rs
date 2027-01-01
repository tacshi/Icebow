//! Who is asked about what no rule tells: a plugin, or the person's own command.

use std::{path::PathBuf, process::Stdio, sync::Arc, time::Duration};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, process::Command};

use super::{Verdict, compact_summary};
use crate::{
    agent::{permits::line::command_line, shape},
    machine::terminals::Tree,
};

/// How long it has in all, from when it is started.
const CLASSIFIER_TIMEOUT: Duration = Duration::from_secs(8);

pub(crate) type ClassifierFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Option<Verdict>> + Send + 'a>>;

pub(crate) trait AmbiguousClassifier: Send + Sync + 'static {
    fn classify<'a>(&'a self, params: &'a Value, allowed_roots: &'a [PathBuf]) -> ClassifierFuture<'a>;
}

#[derive(Clone)]
pub(crate) struct PluginClassifier(pub Arc<dyn AmbiguousClassifier>);

impl std::fmt::Debug for PluginClassifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PluginClassifier(..)")
    }
}

#[derive(Deserialize)]
struct ClassifierReply {
    verdict: String,
    #[serde(default)]
    reason: String,
}

/// All that a reviewer started: it ends with it, and when nobody waits for its answer any more.
struct Started(Option<Tree>);

impl Drop for Started {
    fn drop(&mut self) {
        if let Some(tree) = &self.0 {
            tree.end();
        }
    }
}

/// Asks the person's own reviewer, `script`, about what no rule tells.
pub(super) async fn run_classifier(script: &str, params: &Value, allowed_roots: &[PathBuf]) -> Verdict {
    #[cfg(unix)]
    let mut command = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(script).process_group(0);
        c
    };
    #[cfg(windows)]
    let mut command = {
        let mut c = Command::new("cmd");
        // `cmd` reads its line as written, so quotes must not be escaped. `/S` strips the outer pair alone.
        c.args(["/D", "/S", "/C"]).raw_arg(format!("\"{script}\""));
        c
    };

    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let Ok(mut child) = command.spawn() else { return Verdict::Ask };
    let started = Started(Tree::of(child.id()));

    let payload = json!({
        "kind": params["toolCall"]["kind"],
        "title": params["toolCall"]["title"],
        "command": command_line(&params["toolCall"]),
        "rawInput": params["toolCall"]["rawInput"],
        "folders": allowed_roots.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
    });
    let stdin = child.stdin.take();
    // It may answer before it has read all it is given, or read none of it.
    let tells = async {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(payload.to_string().as_bytes()).await;
            let _ = stdin.shutdown().await;
        }
    };
    let answers = async { tokio::join!(tells, child.wait_with_output()).1 };
    let Ok(Ok(output)) = tokio::time::timeout(CLASSIFIER_TIMEOUT, answers).await else { return Verdict::Ask };
    if let Some(tree) = &started.0 {
        tree.end_after_reap();
    }
    if !output.status.success() {
        return Verdict::Ask;
    }
    let Ok(reply) = serde_json::from_slice::<ClassifierReply>(&output.stdout) else {
        return Verdict::Ask;
    };
    let summary = if reply.reason.trim().is_empty() {
        let fallback = command_line(&params["toolCall"])
            .map(str::to_owned)
            .or_else(|| shape::call_title(&params["toolCall"], None));
        compact_summary(fallback.as_deref().unwrap_or("request"))
    } else {
        compact_summary(&reply.reason)
    };
    match reply.verdict.to_ascii_lowercase().as_str() {
        "allow" => Verdict::Allow(summary),
        "deny" => Verdict::Deny(summary),
        _ => Verdict::Ask,
    }
}
