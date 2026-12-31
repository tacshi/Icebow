//! Small TCP-to-Unix-socket forwarder executed by `icebowd` inside a Linux `bwrap --unshare-net`
//! sandbox so named-server plugins can reach `icebowd`'s host-side Unix-socket proxy over standard
//! `HTTPS_PROXY`/`HTTP_PROXY` loopback URLs while the network namespace stays completely isolated.

#![cfg(unix)]

use std::{
    path::Path,
    process::{ExitCode, Stdio},
    sync::Arc,
};

use tokio::{
    net::{TcpListener, UnixStream},
    process::Command,
    signal::unix::{SignalKind, signal},
    sync::{Semaphore, watch},
};

use super::proxy::{MAX_CONCURRENT_CONNS, ProxyEndpoint};

/// Environment variable used solely to hand the per-process proxy token from `bwrap` into the
/// forwarder; immediately removed before spawning the plugin program.
pub(in crate::host::plugins) const FORWARDER_TOKEN_ENV: &str = "ICEBOW_PROXY_TOKEN";

/// Runs inside `bwrap --unshare-net`: binds `127.0.0.1:0`, sets the plugin's proxy environment
/// variables to point at that loopback port, spawns `program` with inherited stdio, forwards each
/// accepted loopback TCP stream to `unix_socket`, and exits with the plugin's status.
pub fn run_forwarder(unix_socket: &Path, program: &str, args: &[String]) -> ExitCode {
    let token = match std::env::var(FORWARDER_TOKEN_ENV) {
        Ok(tok) if !tok.is_empty() => tok,
        _ => {
            eprintln!("icebowd plugin-proxy-forward: missing {FORWARDER_TOKEN_ENV}");
            return ExitCode::FAILURE;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(why) => {
            eprintln!("icebowd plugin-proxy-forward: could not build runtime: {why}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run_forwarder_async(unix_socket, program, args, &token)) {
        Ok(code) => ExitCode::from(code),
        Err(why) => {
            eprintln!("icebowd plugin-proxy-forward: {why:#}");
            ExitCode::FAILURE
        }
    }
}

pub(super) async fn run_forwarder_async(
    unix_socket: &Path,
    program: &str,
    args: &[String],
    token: &str,
) -> anyhow::Result<u8> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let proxy_url = ProxyEndpoint::proxy_url_for_port(port, token);

    let (stop_tx, stop_rx) = watch::channel(false);
    let sock_path = unix_socket.to_path_buf();
    let conns = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNS));
    let forward_task = tokio::spawn(async move {
        let mut stop = stop_rx;
        loop {
            tokio::select! {
                _ = stop.changed() => break,
                accepted = listener.accept() => {
                    let (mut tcp, _) = match accepted {
                        Ok(pair) => pair,
                        Err(_) => {
                            tokio::select! {
                                _ = stop.changed() => break,
                                _ = tokio::time::sleep(std::time::Duration::from_millis(50)) => continue,
                            }
                        }
                    };
                    let Ok(permit) = conns.clone().try_acquire_owned() else {
                        drop(tcp);
                        continue;
                    };
                    let _ = tcp.set_nodelay(true);
                    let path = sock_path.clone();
                    let mut conn_stop = stop.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let Ok(mut unix) = UnixStream::connect(&path).await else { return };
                        tokio::select! {
                            _ = conn_stop.changed() => {}
                            _ = tokio::io::copy_bidirectional(&mut tcp, &mut unix) => {}
                        }
                    });
                }
            }
        }
    });

    let mut cmd = Command::new(program);
    cmd.args(args)
        .env_remove(FORWARDER_TOKEN_ENV)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .env("HTTPS_PROXY", &proxy_url)
        .env("https_proxy", &proxy_url)
        .env("HTTP_PROXY", &proxy_url)
        .env("http_proxy", &proxy_url)
        .env("ALL_PROXY", &proxy_url)
        .env("all_proxy", &proxy_url)
        .env("NODE_USE_ENV_PROXY", "1")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);

    let mut child = cmd.spawn().map_err(|e| anyhow::anyhow!("could not start `{program}`: {e}"))?;
    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigint = signal(SignalKind::interrupt())?;

    let status = tokio::select! {
        res = child.wait() => res?,
        _ = sigterm.recv() => {
            let _ = child.kill().await;
            child.wait().await?
        }
        _ = sigint.recv() => {
            let _ = child.kill().await;
            child.wait().await?
        }
    };

    let _ = stop_tx.send(true);
    forward_task.abort();

    use std::os::unix::process::ExitStatusExt;
    let code = status
        .code()
        .map(|c| c.clamp(0, 255) as u8)
        .or_else(|| status.signal().map(|sig| (128 + sig).clamp(0, 255) as u8))
        .unwrap_or(1);
    Ok(code)
}
