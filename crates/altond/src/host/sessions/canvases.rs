use std::{path::PathBuf, sync::Arc};

use alton_proto::{Found, Item, ProjectId, Saying, SessionId};
use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::Sessions;
use crate::{
    files,
    host::shared::{Change, Screen},
};

const FOUND: usize = 6;
const MOST_DRAWN: usize = 256 * 1024;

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
        focus: alton_proto::CanvasFocus,
    ) -> Result<Value> {
        let producer = producer.trim();
        let id = id.trim();
        if producer != alton_proto::CANVAS_PRODUCER_AGENT {
            bail!("Session `canvas_open` must use producer `{}`.", alton_proto::CANVAS_PRODUCER_AGENT);
        }
        if !alton_proto::valid_canvas_slug(id) {
            bail!("Canvas id `{id}` must use lowercase letters, digits, `-`, or `_`.");
        }
        if html.len() > alton_proto::MAX_CANVAS_HTML {
            bail!("Canvas HTML is too large: keep it under {} KB.", alton_proto::MAX_CANVAS_HTML / 1024);
        }
        let state_text = serde_json::to_string(&state)?;
        if state_text.len() > alton_proto::MAX_CANVAS_STATE {
            bail!("Canvas state is too large: keep it under {} KB.", alton_proto::MAX_CANVAS_STATE / 1024);
        }
        let title = Some(title.trim()).filter(|t| !t.is_empty()).unwrap_or(id).to_owned();
        let scope = alton_proto::CanvasScope::session(session.clone());
        let (canvas, created) = self.store().upsert_canvas(&scope, producer, id, &title, html, &state, focus)?;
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
        self.shared.tell(Change::Canvas(Box::new(canvas.clone())));
        Ok(json!({
            "canvas": {
                "id": canvas.id,
                "producer": canvas.producer,
                "title": canvas.title,
                "rev": canvas.rev,
                "created": created,
            },
            "told": format!("Canvas `{}` (rev {}) is open in Alton's Stage.", canvas.title, canvas.rev),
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
        patches: &[alton_proto::CanvasPatch],
        state: Option<Value>,
    ) -> Result<Value> {
        let producer = producer.trim();
        let id = id.trim();
        if producer != alton_proto::CANVAS_PRODUCER_AGENT || !alton_proto::valid_canvas_slug(id) {
            bail!(
                "Session `canvas_update` requires producer `{}` and a valid canvas id.",
                alton_proto::CANVAS_PRODUCER_AGENT
            );
        }
        let scope = alton_proto::CanvasScope::session(session.clone());
        let canvas = self.store().update_canvas(&scope, producer, id, title, html, patches, state)?;
        self.shared.tell(Change::Canvas(Box::new(canvas.clone())));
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
        let scope = alton_proto::CanvasScope::session(session.clone());
        let store = self.store();
        let canvas = store
            .canvas(&scope, producer.trim(), id.trim())?
            .ok_or_else(|| anyhow::anyhow!("No canvas `{id}` exists in this session."))?;
        let events = store.canvas_events(&scope, &canvas.producer, &canvas.id, 50)?;
        let mut out = json!({
            "id": canvas.id,
            "producer": canvas.producer,
            "title": canvas.title,
            "rev": canvas.rev,
            "state": canvas.state,
            "events": events,
            "updated_at": canvas.updated_at,
        });
        if include_html {
            out["html"] = Value::String(canvas.html);
        }
        Ok(out)
    }

    pub(in crate::host) fn canvas_set_state(
        &self,
        session: Option<&SessionId>,
        producer: &str,
        id: &str,
        patch: Value,
    ) -> Result<Value> {
        let scope = match session {
            Some(session) => alton_proto::CanvasScope::session(session.clone()),
            None => alton_proto::CanvasScope::Host,
        };
        let canvas = self.store().update_canvas(&scope, producer.trim(), id.trim(), None, None, &[], Some(patch))?;
        self.shared.tell(Change::Canvas(Box::new(canvas.clone())));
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
            Some(session) => alton_proto::CanvasScope::session(session.clone()),
            None => alton_proto::CanvasScope::Host,
        };
        let producer = producer.trim();
        let id = id.trim();
        let event = self.store().record_canvas_event(&scope, producer, id, action, &payload)?;
        if action == "send"
            && let Some(session) = session
        {
            let text = match &payload {
                Value::String(s) if !s.trim().is_empty() => s.trim().to_owned(),
                other => format!("[Canvas `{id}`]: {}", serde_json::to_string(other)?),
            };
            let _ = self.send(&Saying { text, session: Some(session.clone()), ..Saying::default() }, screen);
        }
        if producer != alton_proto::CANVAS_PRODUCER_AGENT {
            self.plugins.on_canvas_event(producer, scope, id.to_owned(), action.to_owned(), payload);
        }
        Ok(json!({ "event": event }))
    }

    pub(in crate::host) fn canvas_close(&self, session: Option<&SessionId>, producer: &str, id: &str) -> Result<Value> {
        let scope = match session {
            Some(session) => alton_proto::CanvasScope::session(session.clone()),
            None => alton_proto::CanvasScope::Host,
        };
        let producer = producer.trim().to_owned();
        let id = id.trim().to_owned();
        let removed = self.store().delete_canvas(&scope, &producer, &id)?;
        if removed {
            self.shared.tell(Change::CanvasRemoved { scope, producer, id });
        }
        Ok(json!({ "removed": removed }))
    }

    pub(in crate::host) fn canvases_for(&self, session: Option<&SessionId>) -> Result<Vec<alton_proto::Canvas>> {
        self.store().canvases(session)
    }

    pub(in crate::host) async fn canvas_share(
        &self,
        session: Option<&SessionId>,
        producer: &str,
        id: &str,
        theme: Option<Value>,
    ) -> Result<Value> {
        let producer = producer.trim();
        let id = id.trim();
        if !alton_proto::valid_canvas_slug(producer) || !alton_proto::valid_canvas_slug(id) {
            bail!("Invalid canvas producer or id.");
        }
        let scope = match session {
            Some(session) => alton_proto::CanvasScope::session(session.clone()),
            None => alton_proto::CanvasScope::Host,
        };
        let canvas = self
            .store()
            .canvas(&scope, producer, id)?
            .ok_or_else(|| anyhow::anyhow!("No canvas `{id}` exists in this scope."))?;
        let shared = super::canvas_share::publish_canvas(&canvas, theme.as_ref()).await?;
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
