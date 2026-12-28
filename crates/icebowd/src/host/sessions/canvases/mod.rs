mod share;
mod stage;

pub(in crate::host) use stage::Stage;

use std::{path::PathBuf, sync::Arc};

use anyhow::{Result, bail};
use icebow_proto::{Found, Item, ProjectId, Saying, SessionId};
use serde_json::{Value, json};

use super::Sessions;
use crate::{
    files,
    host::{
        plugins::{CanvasMutation, CanvasUpsert},
        shared::Screen,
    },
};

const FOUND: usize = 6;
const MOST_DRAWN: usize = 256 * 1024;
/// What `icebow_proto::valid_canvas_slug` takes, for an agent that gave something else.
const CANVAS_SLUG: &str = "1-64 lowercase letters, digits, `-` or `_`";

impl Sessions {
    pub(in crate::host) async fn find(
        &self,
        session: Option<&SessionId>,
        projects: &[ProjectId],
        query: String,
    ) -> Result<Value> {
        let folders = match session {
            Some(session) => self.store().folders(session)?,
            None => {
                let known = self.store().projects()?;
                projects
                    .iter()
                    .filter_map(|id| known.iter().find(|project| project.id == *id).map(|project| project.path.clone()))
                    .map(PathBuf::from)
                    .collect()
            }
        };
        let asked = query.clone();
        let files = tokio::task::spawn_blocking(move || files::find(&folders, &asked, FOUND)).await?;
        Ok(json!({ "found": Found { query, files } }))
    }

    /// Where the words of `query` were said in the sessions here.
    pub(in crate::host) async fn search(&self, query: String) -> Result<Value> {
        let matches = self.shared.said_in(query.clone()).await?;
        Ok(json!({ "query": query, "matches": matches }))
    }

    pub(in crate::host) fn draw(&self, session: &SessionId, title: &str, svg: &str) -> Result<Value> {
        let svg = svg.trim();
        if svg.len() > MOST_DRAWN {
            bail!("That picture is too big to show: keep the SVG under {} KB.", MOST_DRAWN / 1024)
        }
        let whole = svg.starts_with("<svg") && svg.ends_with("</svg>");
        if !whole {
            bail!("Give one whole SVG document, from <svg to </svg>.")
        }
        if unsafe_svg(svg) {
            bail!("A picture here does not run scripts or load outside links: draw it without them.")
        }
        let title = Some(title.trim()).filter(|title| !title.is_empty()).unwrap_or("A picture").to_owned();
        self.record(session, Item::Visual { title, svg: svg.to_owned() }, None)?;
        Ok(json!({ "told": "It shows in the session now, where the person reads your answer." }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::host) fn canvas_open(
        &self,
        session: &SessionId,
        producer: &str,
        id: &str,
        title: &str,
        html: &str,
        state: Value,
        focus: icebow_proto::CanvasFocus,
        display: icebow_proto::CanvasDisplay,
        height: Option<u32>,
    ) -> Result<Value> {
        let producer = producer.trim();
        let id = id.trim();
        if producer != icebow_proto::CANVAS_PRODUCER_AGENT {
            bail!("Session `canvas_open` must use producer `{}`.", icebow_proto::CANVAS_PRODUCER_AGENT);
        }
        if !icebow_proto::valid_canvas_slug(id) {
            bail!("Canvas id `{id}` must be {CANVAS_SLUG}.");
        }
        if html.len() > icebow_proto::MAX_CANVAS_HTML {
            bail!("Canvas HTML is too large: keep it under {} KB.", icebow_proto::MAX_CANVAS_HTML / 1024);
        }
        let state_text = serde_json::to_string(&state)?;
        if state_text.len() > icebow_proto::MAX_CANVAS_STATE {
            bail!("Canvas state is too large: keep it under {} KB.", icebow_proto::MAX_CANVAS_STATE / 1024);
        }
        let title = Some(title.trim()).filter(|t| !t.is_empty()).unwrap_or(id).to_owned();
        let height = height.map(icebow_proto::clamp_canvas_height);
        let scope = icebow_proto::CanvasScope::session(session.clone());
        let (canvas, created) = self.stage.open(CanvasUpsert {
            scope: &scope,
            producer,
            id,
            title: &title,
            html,
            state: &state,
            focus,
            display,
            height,
            mcp_app: None,
        })?;
        if created {
            self.record(
                session,
                Item::Canvas {
                    producer: canvas.producer.clone(),
                    id: canvas.id.clone(),
                    title: canvas.title.clone(),
                    rev: canvas.rev,
                },
                None,
            )?;
        }
        let where_shown = match canvas.display {
            icebow_proto::CanvasDisplay::Inline => "inline in this session",
            icebow_proto::CanvasDisplay::Stage => "in Icebow's Stage",
        };
        Ok(json!({
            "canvas": {
                "id": canvas.id,
                "producer": canvas.producer,
                "title": canvas.title,
                "rev": canvas.rev,
                "display": canvas.display,
                "created": created,
            },
            "told": format!("Canvas `{}` (rev {}) is open {where_shown}.", canvas.title, canvas.rev),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::host) fn canvas_update(
        &self,
        session: &SessionId,
        producer: &str,
        id: &str,
        title: Option<&str>,
        html: Option<&str>,
        patches: &[icebow_proto::CanvasPatch],
        state: Option<Value>,
    ) -> Result<Value> {
        let producer = producer.trim();
        let id = id.trim();
        if producer != icebow_proto::CANVAS_PRODUCER_AGENT {
            bail!("Session `canvas_update` must use producer `{}`.", icebow_proto::CANVAS_PRODUCER_AGENT);
        }
        if !icebow_proto::valid_canvas_slug(id) {
            bail!("Canvas id `{id}` must be {CANVAS_SLUG}.");
        }
        let scope = icebow_proto::CanvasScope::session(session.clone());
        let canvas = self.stage.update(CanvasMutation { scope: &scope, producer, id, title, html, patches, state })?;
        Ok(json!({
            "canvas": {
                "id": canvas.id,
                "producer": canvas.producer,
                "title": canvas.title,
                "rev": canvas.rev,
            },
            "told": format!("Updated canvas `{}` to rev {}.", canvas.title, canvas.rev),
        }))
    }

    pub(in crate::host) fn canvas_read(
        &self,
        session: &SessionId,
        producer: &str,
        id: &str,
        include_html: bool,
    ) -> Result<Value> {
        let scope = icebow_proto::CanvasScope::session(session.clone());
        self.stage.read(&scope, producer.trim(), id.trim(), include_html)
    }

    pub(in crate::host) fn canvas_set_state(
        &self,
        session: Option<&SessionId>,
        producer: &str,
        id: &str,
        patch: Value,
    ) -> Result<Value> {
        let scope = match session {
            Some(session) => icebow_proto::CanvasScope::session(session.clone()),
            None => icebow_proto::CanvasScope::Host,
        };
        let canvas = self.stage.update(CanvasMutation {
            scope: &scope,
            producer: producer.trim(),
            id: id.trim(),
            title: None,
            html: None,
            patches: &[],
            state: Some(patch),
        })?;
        Ok(json!({ "rev": canvas.rev }))
    }

    pub(in crate::host) fn canvas_event(
        self: &Arc<Self>,
        session: Option<&SessionId>,
        producer: &str,
        id: &str,
        action: &str,
        payload: Value,
        screen: Screen,
    ) -> Result<Value> {
        let scope = match session {
            Some(session) => icebow_proto::CanvasScope::session(session.clone()),
            None => icebow_proto::CanvasScope::Host,
        };
        let producer = producer.trim();
        let id = id.trim();
        let event = self.stage.heard(&scope, producer, id, action, &payload)?;
        let mut sent = Ok(());
        if action == "send"
            && let Some(session) = session
        {
            let text = match &payload {
                Value::String(s) if !s.trim().is_empty() => s.trim().to_owned(),
                other => format!("[Canvas `{id}`]: {}", serde_json::to_string(other)?),
            };
            sent = self.send(&Saying { text, session: Some(session.clone()), ..Saying::default() }, screen).map(drop);
        }
        if producer != icebow_proto::CANVAS_PRODUCER_AGENT {
            self.plugins.on_canvas_event(producer, scope, id.to_owned(), action.to_owned(), payload);
        }
        sent?;
        Ok(json!({ "event": event }))
    }

    pub(in crate::host) fn canvas_close(&self, session: Option<&SessionId>, producer: &str, id: &str) -> Result<Value> {
        let scope = match session {
            Some(session) => icebow_proto::CanvasScope::session(session.clone()),
            None => icebow_proto::CanvasScope::Host,
        };
        let removed = self.stage.close(&scope, producer.trim(), id.trim())?;
        Ok(json!({ "removed": removed }))
    }

    pub(in crate::host) fn canvases_for(&self, session: Option<&SessionId>) -> Result<Vec<icebow_proto::Canvas>> {
        self.stage.list(session)
    }

    pub(in crate::host) async fn canvas_share_accounts(&self) -> Result<Value> {
        let connectors = self.plugins.connectors();
        let accounts = share::list_cloudflare_accounts(&connectors).await?;
        Ok(serde_json::to_value(accounts)?)
    }

    pub(in crate::host) async fn canvas_share(
        &self,
        session: Option<&SessionId>,
        producer: &str,
        id: &str,
        theme: Option<Value>,
        account_id: Option<&str>,
    ) -> Result<Value> {
        let producer = producer.trim();
        let id = id.trim();
        if !icebow_proto::valid_canvas_slug(producer) || !icebow_proto::valid_canvas_slug(id) {
            bail!("Invalid canvas producer or id.");
        }
        let scope = match session {
            Some(session) => icebow_proto::CanvasScope::session(session.clone()),
            None => icebow_proto::CanvasScope::Host,
        };
        let canvas = self
            .stage
            .get(&scope, producer, id)?
            .ok_or_else(|| anyhow::anyhow!("No canvas `{id}` exists in this scope."))?;
        let connectors = self.plugins.connectors();
        let shared = share::publish_canvas(&connectors, &canvas, theme.as_ref(), account_id).await?;
        Ok(serde_json::to_value(shared)?)
    }
}

fn unsafe_svg(svg: &str) -> bool {
    let lower = svg.to_ascii_lowercase();
    for bad in [
        "<script",
        ":script",
        "<foreignobject",
        ":foreignobject",
        "<iframe",
        "<object",
        "<embed",
        "<image",
        "<set",
        ":set",
        "<animate",
        ":animate",
        "@import",
        "javascript:",
        "vbscript:",
        "data:text/html",
        "&#",
    ] {
        if lower.contains(bad) {
            return true;
        }
    }
    let mut url_scan = lower.as_str();
    while let Some(pos) = url_scan.find("url(") {
        let val = url_scan[pos + 4..].trim_start().trim_start_matches(['"', '\'']).trim_start();
        if !val.starts_with('#') {
            return true;
        }
        url_scan = &url_scan[pos + 4..];
    }
    for attr in ["href", "src"] {
        let mut rest = lower.as_str();
        while let Some(pos) = rest.find(attr) {
            let after = rest[pos + attr.len()..].trim_start();
            if let Some(val) = after.strip_prefix('=') {
                let val = val.trim_start().trim_start_matches(['"', '\'']).trim_start();
                if val.starts_with("http://")
                    || val.starts_with("https://")
                    || val.starts_with("//")
                    || val.starts_with("data:")
                {
                    return true;
                }
            }
            rest = &rest[pos + attr.len()..];
        }
    }
    let bytes = lower.as_bytes();
    for i in 0..bytes.len().saturating_sub(3) {
        let boundary = bytes[i].is_ascii_whitespace() || matches!(bytes[i], b'/' | b'"' | b'\'');
        if boundary && &bytes[i + 1..i + 3] == b"on" {
            let mut j = i + 3;
            while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            if j > i + 3 {
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'=' {
                    return true;
                }
            }
        }
    }
    false
}
