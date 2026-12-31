//! WebSocket dialer for Icebow webhooks, built on the shared proxy-aware [`crate::http::dial`]
//! tunnel dialer and [`crate::http::tls_connector`].

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use reqwest::Url;
use rustls_pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{
        client::IntoClientRequest,
        http::header::{AUTHORIZATION, HeaderValue},
        protocol::WebSocketConfig,
    },
};

use crate::http::dial::{UpstreamError, connect_tunnel};

const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_WS_MESSAGE_BYTES: usize = 1024 * 1024;

pub(crate) trait AsyncIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncIo for T {}

pub(crate) type BoxStream = Box<dyn AsyncIo>;
pub(crate) type HookWebSocket = WebSocketStream<BoxStream>;

pub(crate) async fn connect_ws(ws_url: &str, bearer_token: Option<&str>) -> Result<HookWebSocket> {
    tokio::time::timeout(DIAL_TIMEOUT, connect_ws_inner(ws_url, bearer_token))
        .await
        .map_err(|_| anyhow!("timed out connecting to webhook relay"))?
}

async fn connect_ws_inner(ws_url: &str, bearer_token: Option<&str>) -> Result<HookWebSocket> {
    let parsed = Url::parse(ws_url).context("invalid webhook relay URL")?;
    let use_tls = match parsed.scheme() {
        "wss" => true,
        "ws" => false,
        other => bail!("unsupported webhook relay scheme `{other}`"),
    };
    let host =
        parsed.host_str().context("webhook relay URL has no host")?.trim_matches(|c| c == '[' || c == ']').to_owned();
    let port = parsed.port_or_known_default().context("webhook relay URL has no port")?;

    let settings = icebow_link::proxy();
    let upstream = connect_tunnel(&host, port, true, use_tls, &settings, None).await.map_err(|err| match err {
        UpstreamError::BlockedIp => anyhow!("webhook relay address is blocked"),
        UpstreamError::Connect(e) => e.context("could not reach webhook relay"),
    })?;
    let raw_stream: BoxStream = Box::new(upstream);

    let stream: BoxStream = if use_tls {
        let connector = crate::http::tls_connector()?;
        let server_name = ServerName::try_from(host.clone()).map_err(|_| anyhow!("invalid TLS host `{host}`"))?;
        let tls =
            connector.connect(server_name, raw_stream).await.context("TLS handshake with webhook relay failed")?;
        Box::new(tls)
    } else {
        raw_stream
    };

    let mut req = ws_url.into_client_request().context("could not build WebSocket request")?;
    if let Some(tok) = bearer_token.map(str::trim).filter(|s| !s.is_empty()) {
        let val = HeaderValue::from_str(&format!("Bearer {tok}")).context("invalid ICEBOW_HOOKS_TOKEN")?;
        req.headers_mut().insert(AUTHORIZATION, val);
    }

    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(MAX_WS_MESSAGE_BYTES);
    cfg.max_frame_size = Some(MAX_WS_MESSAGE_BYTES);

    let (ws, _resp) = client_async_with_config(req, stream, Some(cfg))
        .await
        .map_err(|err| anyhow!("WebSocket handshake failed: {err}"))?;
    Ok(ws)
}
