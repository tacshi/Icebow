//! The canvases on Icebow's Stage, kept in `canvases` and `canvas_events`: opening, changing and
//! closing them, the events people send from them, and telling devices as they change. Agents
//! reach them through their session's tools, plugins through the host bridge.

use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use icebow_proto::{Canvas, CanvasDisplay, CanvasEvent, CanvasFocus, CanvasMcpApp, CanvasScope, SessionId};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::host::{
    plugins::{CanvasMutation, CanvasUpsert},
    shared::{Change, Shared},
};

/// Events kept per canvas.
const MOST_EVENTS: usize = 200;
/// Events a reader sees.
const EVENTS_READ: usize = 50;
const COLUMNS: &str =
    "SELECT scope, producer, id, title, rev, html, state, focus, updated_ms, display, height, mcp_app FROM canvases";

pub(in crate::host) struct Stage {
    shared: Arc<Shared>,
}

impl Stage {
    pub(in crate::host) fn new(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    /// Opens a canvas, or replaces the one with its id, and shows it. Says whether it is new.
    pub(in crate::host) fn open(&self, req: CanvasUpsert<'_>) -> Result<(Canvas, bool)> {
        let key = scope_key(req.scope);
        let state = serde_json::to_string(req.state)?;
        let mcp_app_json = req.mcp_app.map(serde_json::to_string).transpose()?;
        let height_sql = req.height.map(i64::from);
        let now = now_ms();
        let rev: Option<i64> = self.shared.store().write(|tx| {
            let rev: Option<i64> = tx
                .query_row(
                    "SELECT rev FROM canvases WHERE scope = ?1 AND producer = ?2 AND id = ?3",
                    params![key, req.producer, req.id],
                    |r| r.get(0),
                )
                .optional()?;
            let next = rev.map_or(1, |rev| rev.max(0) + 1);
            tx.execute(
                "INSERT INTO canvases (scope, producer, id, title, rev, html, state, focus, updated_ms, display, height, mcp_app)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(scope, producer, id) DO UPDATE SET
                     title = excluded.title,
                     rev = excluded.rev,
                     html = excluded.html,
                     state = excluded.state,
                     focus = excluded.focus,
                     updated_ms = excluded.updated_ms,
                     display = excluded.display,
                     height = excluded.height,
                     mcp_app = excluded.mcp_app",
                params![
                    key,
                    req.producer,
                    req.id,
                    req.title,
                    next,
                    req.html,
                    state,
                    focus_name(req.focus),
                    sql(now),
                    display_name(req.display),
                    height_sql,
                    mcp_app_json
                ],
            )?;
            Ok(rev)
        })?;
        let canvas = Canvas {
            id: req.id.to_owned(),
            producer: req.producer.to_owned(),
            scope: req.scope.clone(),
            title: req.title.to_owned(),
            rev: rev.map_or(1, |rev| rev.max(0) as u64 + 1),
            html: req.html.to_owned(),
            state: req.state.clone(),
            updated_at: now,
            focus: req.focus,
            display: req.display,
            height: req.height,
            mcp_app: req.mcp_app.cloned(),
        };
        self.show(&canvas);
        Ok((canvas, rev.is_none()))
    }

    /// Changes a canvas: its title, its whole page or patches to it, and merges into its state.
    pub(in crate::host) fn update(&self, req: CanvasMutation<'_>) -> Result<Canvas> {
        let key = scope_key(req.scope);
        let mut store = self.shared.store();
        let mut canvas = store
            .read(|tx| Ok(find(tx, &key, req.producer, req.id)?))?
            .ok_or_else(|| anyhow!("No canvas `{}` exists in this scope.", req.id))?;
        let before = (canvas.title.clone(), canvas.html.clone(), canvas.state.clone());
        if let Some(title) = req.title.map(str::trim).filter(|t| !t.is_empty()) {
            canvas.title = title.to_owned();
        }
        if let Some(html) = req.html {
            canvas.html = html.to_owned();
        }
        for patch in req.patches {
            if patch.find.is_empty() {
                bail!("A canvas patch's `find` string cannot be empty.");
            }
            if !canvas.html.contains(&patch.find) {
                bail!("Could not find patch target in canvas `{}` HTML.", req.id);
            }
            canvas.html = canvas.html.replacen(&patch.find, &patch.replace, 1);
        }
        if let Some(state) = req.state {
            icebow_proto::merge_json_state(&mut canvas.state, state);
        }
        if canvas.title == before.0 && canvas.html == before.1 && canvas.state == before.2 {
            return Ok(canvas);
        }
        if canvas.html.len() > icebow_proto::MAX_CANVAS_HTML {
            bail!("Canvas HTML is too large: keep it under {} KB.", icebow_proto::MAX_CANVAS_HTML / 1024);
        }
        let state = serde_json::to_string(&canvas.state)?;
        if state.len() > icebow_proto::MAX_CANVAS_STATE {
            bail!("Canvas state is too large: keep it under {} KB.", icebow_proto::MAX_CANVAS_STATE / 1024);
        }
        canvas.rev += 1;
        canvas.updated_at = now_ms();
        store.write(|tx| {
            tx.execute(
                "UPDATE canvases SET title = ?1, rev = ?2, html = ?3, state = ?4, updated_ms = ?5
                 WHERE scope = ?6 AND producer = ?7 AND id = ?8",
                params![
                    canvas.title,
                    sql(canvas.rev),
                    canvas.html,
                    state,
                    sql(canvas.updated_at),
                    key,
                    req.producer,
                    req.id
                ],
            )?;
            Ok(())
        })?;
        drop(store);
        self.show(&canvas);
        Ok(canvas)
    }

    /// A canvas as its producer reads it back: its state, its latest events, and its page if asked.
    pub(in crate::host) fn read(&self, scope: &CanvasScope, producer: &str, id: &str, html: bool) -> Result<Value> {
        let key = scope_key(scope);
        let (canvas, events) = self
            .shared
            .store()
            .read(|tx| {
                let Some(canvas) = find(tx, &key, producer, id)? else { return Ok(None) };
                let events = events_of(tx, &key, &canvas.producer, &canvas.id, EVENTS_READ)?;
                Ok(Some((canvas, events)))
            })?
            .ok_or_else(|| match scope {
                CanvasScope::Session { .. } => anyhow!("No canvas `{id}` exists in this session."),
                CanvasScope::Host => anyhow!("No canvas `{id}` exists in this scope."),
            })?;
        let mut out = json!({
            "id": canvas.id,
            "producer": canvas.producer,
            "title": canvas.title,
            "rev": canvas.rev,
            "state": canvas.state,
            "events": events,
            "updated_at": canvas.updated_at,
        });
        if html {
            out["html"] = Value::String(canvas.html);
        }
        Ok(out)
    }

    pub(in crate::host) fn get(&self, scope: &CanvasScope, producer: &str, id: &str) -> Result<Option<Canvas>> {
        let key = scope_key(scope);
        self.shared.store().read(|tx| Ok(find(tx, &key, producer, id)?))
    }

    /// The host's canvases, and the session's too when one is given, oldest change first.
    pub(in crate::host) fn list(&self, session: Option<&SessionId>) -> Result<Vec<Canvas>> {
        let session_key = session.map(|session| scope_key(&CanvasScope::session(session.clone())));
        let mut all = self.shared.store().read(|tx| {
            tx.prepare(&format!("{COLUMNS} WHERE scope = ?1 OR scope = 'host' ORDER BY updated_ms ASC, id ASC"))?
                .query_map([session_key.as_deref().unwrap_or("host")], canvas_row)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })?;
        all.retain(|c| !c.id.is_empty());
        Ok(all)
    }

    /// Keeps an event a person sent from a canvas, and the latest [`MOST_EVENTS`] before it.
    pub(in crate::host) fn heard(
        &self,
        scope: &CanvasScope,
        producer: &str,
        id: &str,
        action: &str,
        payload: &Value,
    ) -> Result<CanvasEvent> {
        let key = scope_key(scope);
        let text = serde_json::to_string(payload)?;
        let at = now_ms();
        let seq = self.shared.store().write(|tx| {
            // What is sent from one that was closed meanwhile would wait for the next of its name.
            if find(tx, &key, producer, id)?.is_none() {
                bail!("That canvas is closed.");
            }
            tx.execute(
                "INSERT INTO canvas_events (scope, producer, canvas_id, action, payload, at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![key, producer, id, action, text, sql(at)],
            )?;
            let seq = tx.last_insert_rowid().max(0) as u64;
            tx.execute(
                "DELETE FROM canvas_events
                 WHERE scope = ?1 AND producer = ?2 AND canvas_id = ?3
                   AND seq <= COALESCE((
                       SELECT seq FROM canvas_events
                       WHERE scope = ?1 AND producer = ?2 AND canvas_id = ?3
                       ORDER BY seq DESC LIMIT 1 OFFSET ?4
                   ), -1)",
                params![key, producer, id, MOST_EVENTS as i64],
            )?;
            Ok(seq)
        })?;
        Ok(CanvasEvent { seq, action: action.to_owned(), payload: payload.clone(), at })
    }

    /// Closes a canvas and its events, saying whether there was one.
    pub(in crate::host) fn close(&self, scope: &CanvasScope, producer: &str, id: &str) -> Result<bool> {
        let key = scope_key(scope);
        let removed = self.shared.store().write(|tx| {
            tx.execute(
                "DELETE FROM canvas_events WHERE scope = ?1 AND producer = ?2 AND canvas_id = ?3",
                params![key, producer, id],
            )?;
            Ok(tx.execute(
                "DELETE FROM canvases WHERE scope = ?1 AND producer = ?2 AND id = ?3",
                params![key, producer, id],
            )?)
        })? > 0;
        if removed {
            self.shared.tell(Change::CanvasRemoved {
                scope: scope.clone(),
                producer: producer.to_owned(),
                id: id.to_owned(),
            });
        }
        Ok(removed)
    }

    /// Clears an archived session's canvases.
    pub(in crate::host) fn clear(&self, session: &SessionId) -> Result<()> {
        let key = scope_key(&CanvasScope::session(session.clone()));
        self.shared.store().write(|tx| {
            tx.execute("DELETE FROM canvas_events WHERE scope = ?1", [&key])?;
            tx.execute("DELETE FROM canvases WHERE scope = ?1", [&key])?;
            Ok(())
        })?;
        Ok(())
    }

    fn show(&self, canvas: &Canvas) {
        self.shared.tell(Change::Canvas(Box::new(canvas.clone())));
    }
}

fn find(db: &Connection, key: &str, producer: &str, id: &str) -> rusqlite::Result<Option<Canvas>> {
    db.query_row(
        &format!("{COLUMNS} WHERE scope = ?1 AND producer = ?2 AND id = ?3"),
        params![key, producer, id],
        canvas_row,
    )
    .optional()
}

fn events_of(db: &Connection, key: &str, producer: &str, id: &str, limit: usize) -> rusqlite::Result<Vec<CanvasEvent>> {
    db.prepare(
        "SELECT seq, action, payload, at_ms FROM (
             SELECT seq, action, payload, at_ms FROM canvas_events
             WHERE scope = ?1 AND producer = ?2 AND canvas_id = ?3
             ORDER BY seq DESC LIMIT ?4
         ) ORDER BY seq ASC",
    )?
    .query_map(params![key, producer, id, limit as i64], |r| {
        let payload: String = r.get(2)?;
        Ok(CanvasEvent {
            seq: r.get::<_, i64>(0)?.max(0) as u64,
            action: r.get(1)?,
            payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
            at: r.get::<_, i64>(3)?.max(0) as u64,
        })
    })?
    .collect()
}

fn canvas_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Canvas> {
    let scope: String = r.get(0)?;
    let state: String = r.get(6)?;
    let focus: String = r.get(7)?;
    let display: String = r.get::<_, Option<String>>(9)?.unwrap_or_default();
    let height: Option<u32> = r.get::<_, Option<i64>>(10)?.and_then(|v| u32::try_from(v).ok());
    let mcp_app: Option<CanvasMcpApp> = r.get::<_, Option<String>>(11)?.and_then(|raw| serde_json::from_str(&raw).ok());
    Ok(Canvas {
        scope: match scope.strip_prefix("session:") {
            Some(session) if !session.is_empty() => CanvasScope::session(SessionId(session.to_owned())),
            _ => CanvasScope::Host,
        },
        producer: r.get(1)?,
        id: r.get(2)?,
        title: r.get(3)?,
        rev: r.get::<_, i64>(4)?.max(1) as u64,
        html: r.get(5)?,
        state: serde_json::from_str(&state).unwrap_or_else(|_| json!({})),
        updated_at: r.get::<_, i64>(8)?.max(0) as u64,
        focus: if focus == "passive" { CanvasFocus::Passive } else { CanvasFocus::Auto },
        display: if display == "inline" { CanvasDisplay::Inline } else { CanvasDisplay::Stage },
        height,
        mcp_app,
    })
}

fn scope_key(scope: &CanvasScope) -> String {
    match scope {
        CanvasScope::Session { session } => format!("session:{}", session.0),
        CanvasScope::Host => "host".to_owned(),
    }
}

fn focus_name(focus: CanvasFocus) -> &'static str {
    match focus {
        CanvasFocus::Auto => "auto",
        CanvasFocus::Passive => "passive",
    }
}

fn display_name(display: CanvasDisplay) -> &'static str {
    match display {
        CanvasDisplay::Inline => "inline",
        CanvasDisplay::Stage => "stage",
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn sql(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use icebow_proto::{CANVAS_PRODUCER_AGENT, CanvasPatch};

    use super::*;

    #[test]
    fn a_canvas_opens_takes_patches_and_events_and_closes() {
        let home = std::env::temp_dir().join(format!("icebow-stage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let stage = Stage::new(Shared::open(&home).unwrap());
        let session = SessionId("w1".into());
        let scope = CanvasScope::session(session.clone());

        let (opened, new) = stage
            .open(CanvasUpsert {
                scope: &scope,
                producer: CANVAS_PRODUCER_AGENT,
                id: "pricing",
                title: "Pricing",
                html: "<div>Old</div>",
                state: &json!({ "tier": "pro", "seats": 3 }),
                focus: CanvasFocus::Auto,
                display: CanvasDisplay::Stage,
                height: None,
                mcp_app: None,
            })
            .unwrap();
        assert!(new);
        assert_eq!(opened.rev, 1);

        let patched = stage
            .update(CanvasMutation {
                scope: &scope,
                producer: CANVAS_PRODUCER_AGENT,
                id: "pricing",
                title: Some("Pricing v2"),
                html: None,
                patches: &[CanvasPatch { find: "Old".into(), replace: "New".into() }],
                state: Some(json!({ "seats": 5, "trial": true })),
            })
            .unwrap();
        assert_eq!(patched.rev, 2);
        assert_eq!(patched.title, "Pricing v2");
        assert_eq!(patched.html, "<div>New</div>");
        assert_eq!(patched.state, json!({ "tier": "pro", "seats": 5, "trial": true }));
        assert_eq!(stage.get(&scope, CANVAS_PRODUCER_AGENT, "pricing").unwrap(), Some(patched.clone()));

        let unchanged = stage
            .update(CanvasMutation {
                scope: &scope,
                producer: CANVAS_PRODUCER_AGENT,
                id: "pricing",
                title: Some("Pricing v2"),
                html: None,
                patches: &[],
                state: Some(json!({ "seats": 5 })),
            })
            .unwrap();
        assert_eq!(unchanged.rev, 2, "identical canvas update should not bump rev");
        assert_eq!(unchanged, patched);

        let event = stage.heard(&scope, CANVAS_PRODUCER_AGENT, "pricing", "submit", &json!({ "ok": true })).unwrap();
        assert_eq!(event.action, "submit");
        let read = stage.read(&scope, CANVAS_PRODUCER_AGENT, "pricing", false).unwrap();
        assert_eq!(read["events"].as_array().unwrap().len(), 1);
        assert!(read.get("html").is_none());
        assert_eq!(stage.list(Some(&session)).unwrap().len(), 1);
        assert!(stage.list(None).unwrap().is_empty(), "the host's own list leaves the session's canvases out");

        assert!(stage.close(&scope, CANVAS_PRODUCER_AGENT, "pricing").unwrap());
        assert!(!stage.close(&scope, CANVAS_PRODUCER_AGENT, "pricing").unwrap());
        assert!(stage.list(Some(&session)).unwrap().is_empty());
        assert!(stage.read(&scope, CANVAS_PRODUCER_AGENT, "pricing", false).is_err());
        assert!(
            stage.heard(&scope, CANVAS_PRODUCER_AGENT, "pricing", "submit", &json!({ "late": true })).is_err(),
            "a closed canvas hears nothing more"
        );

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn inline_canvas_and_mcp_app_metadata_round_trip_through_sqlite() {
        let home = std::env::temp_dir().join(format!("icebow-stage-mcp-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let stage = Stage::new(Shared::open(&home).unwrap());
        let session = SessionId("w-inline".into());
        let scope = CanvasScope::session(session.clone());
        let mcp_app = CanvasMcpApp {
            app_name: "Open Artifacts".into(),
            resource_uri: "ui://open-artifacts/card.html".into(),
            tool_name: "ShowArtifact".into(),
            tool_input: json!({ "id": "art_1" }),
            tool_result: json!({ "content": [{ "type": "text", "text": "ok" }] }),
            csp: Some(icebow_proto::CanvasCsp {
                connect_domains: vec!["http://127.0.0.1:4800".into()],
                resource_domains: vec![],
                frame_domains: vec![],
                base_uri_domains: vec![],
            }),
            view_url: Some("http://127.0.0.1:4800/a/art_1".into()),
            prefers_border: true,
        };

        let (opened, created) = stage
            .open(CanvasUpsert {
                scope: &scope,
                producer: "open-artifacts",
                id: "app-show-1",
                title: "Deck",
                html: "<div>Slides</div>",
                state: &json!({}),
                focus: CanvasFocus::Passive,
                display: CanvasDisplay::Inline,
                height: Some(460),
                mcp_app: Some(&mcp_app),
            })
            .unwrap();
        assert!(created);
        assert_eq!(opened.display, CanvasDisplay::Inline);
        assert_eq!(opened.height, Some(460));
        assert_eq!(opened.mcp_app.as_ref(), Some(&mcp_app));

        let reloaded = stage.get(&scope, "open-artifacts", "app-show-1").unwrap().unwrap();
        assert_eq!(reloaded, opened);

        let _ = std::fs::remove_dir_all(&home);
    }
}
