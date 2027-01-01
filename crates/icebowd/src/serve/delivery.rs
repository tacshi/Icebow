//! What one client is told: each change as it comes, and how everything stands when it begins to
//! follow something or fell behind.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use anyhow::Result;
use icebow_link::Says;
use icebow_proto::{Canvas, CanvasScope, Event, Frame, Hello, NO_POSTS, Seq, SessionId, TeamSnapshot};
use tokio::io::AsyncWriteExt;

use super::wire::Takes;
use crate::host::{Change, Host, Screen, Written};

const MAX_WATCHING: usize = 128;
const REPLAY_FLUSH_BYTES: usize = 64 * 1024;

/// LRU-bounded set of sessions watched by a single client connection, keeping each session's last
/// delivered timeline sequence number.
pub(super) struct WatchedSessions {
    entries: HashMap<SessionId, Seq>,
    order: Vec<SessionId>,
    cap: usize,
}

impl Default for WatchedSessions {
    fn default() -> Self {
        Self::with_cap(MAX_WATCHING)
    }
}

impl WatchedSessions {
    pub(super) fn with_cap(cap: usize) -> Self {
        Self { entries: HashMap::new(), order: Vec::new(), cap }
    }

    pub(super) fn get(&self, session: &SessionId) -> Option<Seq> {
        self.entries.get(session).copied()
    }

    pub(super) fn contains(&self, session: &SessionId) -> bool {
        self.entries.contains_key(session)
    }

    pub(super) fn touch(&mut self, session: SessionId, seq: Seq) {
        if let Some(pos) = self.order.iter().position(|id| id == &session) {
            let kept = self.order.remove(pos);
            self.order.push(kept);
            self.entries.insert(session, seq);
            return;
        }
        while self.entries.len() >= self.cap {
            let Some(oldest) = self.order.first().cloned() else { break };
            self.order.remove(0);
            self.entries.remove(&oldest);
        }
        self.order.push(session.clone());
        self.entries.insert(session, seq);
    }

    fn remove(&mut self, session: &SessionId) {
        self.entries.remove(session);
        self.order.retain(|id| id != session);
    }

    pub(super) fn snapshot(&self) -> Vec<(SessionId, Seq)> {
        self.order.iter().rev().filter_map(|id| self.entries.get(id).map(|&seq| (id.clone(), seq))).collect()
    }
}

/// A canvas by where it is, whose it is, and its name there.
type CanvasKey = (CanvasScope, String, String);

pub(super) struct Delivery {
    host: Arc<Host>,
    write: Says,
    takes: Takes,
    /// Whether it is on a device of the person's, rather than on this computer.
    is_device: bool,
    /// The number this app goes by while it is connected, once it said it is one.
    app: Option<u64>,
    shell: Option<Seq>,
    /// Set when the client follows the sessions by `Call::SubscribeLight`: the session it asked for,
    /// so that it is told of few again when it fell behind.
    shell_light: Option<Option<SessionId>>,
    watching: WatchedSessions,
    /// The canvases it was told of, each as it was then.
    canvases: HashMap<CanvasKey, u64>,
}

impl Delivery {
    pub(super) fn new(host: Arc<Host>, write: Says, is_device: bool) -> Self {
        Self {
            host,
            write,
            takes: Takes::default(),
            is_device,
            app: None,
            shell: None,
            shell_light: None,
            watching: WatchedSessions::default(),
            canvases: HashMap::new(),
        }
    }

    /// Notes what the client can take, by its hello.
    pub(super) fn takes(&mut self, theirs: &Hello) {
        self.takes = Takes::of(theirs, self.is_device);
    }

    /// The number of the app the client is, if it is one.
    pub(super) fn app(&self) -> Option<u64> {
        self.app
    }

    /// Notes that the client is an app, and gives it its number with `opened`, which is told whether it
    /// plays the sounds of plugins.
    pub(super) fn is_app(&mut self, opened: impl FnOnce(bool) -> u64) {
        self.app.get_or_insert_with(|| opened(self.takes.plugin_audio));
    }

    /// Whether the client follows the sessions of this host.
    pub(super) fn follows_sessions(&self) -> bool {
        self.shell.is_some()
    }

    pub(super) async fn send(&mut self, frame: &Frame) -> Result<()> {
        let mut batch = Vec::new();
        let encoded = self.takes.encode(frame, &mut batch);
        self.write_out(&mut batch, true).await?;
        encoded
    }

    async fn write_out(&mut self, batch: &mut Vec<u8>, is_last: bool) -> Result<()> {
        if !batch.is_empty() {
            self.write.write_all(batch).await?;
            batch.clear();
            if is_last {
                self.write.flush().await?;
            }
        }
        Ok(())
    }

    /// Sends the frame of a change, which is the same for each client on a `screen` as this one's.
    async fn send_told(&mut self, written: &Written, screen: Screen, frame: impl Fn() -> Frame) -> Result<()> {
        let Some(wire) = written.or_write(screen, self.takes.compresses(), || self.takes.whole(&frame())) else {
            return self.send(&frame()).await;
        };
        self.write.write_all(&wire).await?;
        Ok(self.write.flush().await?)
    }

    /// Passes a change on, if the client follows what changed.
    pub(super) async fn pass_on(&mut self, (change, written): &(Change, Written), screen: Screen) -> Result<()> {
        let follows = self.shell.is_some();
        let frame = match change {
            Change::Settings => {
                let host = self.host.clone();
                return self.send_told(written, screen, || Frame::Settings(Box::new(host.settings_for(screen)))).await;
            }
            Change::Shell(event) => {
                if self.shell.is_none_or(|heard| event.seq() <= heard) {
                    return Ok(());
                }
                self.shell = Some(event.seq());
                Frame::Event(event.clone())
            }
            Change::Item { session, timed } => match self.watching.get(session) {
                Some(heard) if timed.seq == heard.next() => {
                    self.watching.touch(session.clone(), timed.seq);
                    timed.clone().frame(session.clone())
                }
                Some(heard) if timed.seq > heard => {
                    let mut batch = Vec::new();
                    let last = self.replay(session, Some(heard), &mut batch).await?;
                    self.watching.touch(session.clone(), last);
                    return self.write_out(&mut batch, true).await;
                }
                _ => return Ok(()),
            },
            Change::Saying { session, text } if self.watching.contains(session) => {
                Frame::Saying { session: session.clone(), text: text.clone() }
            }
            Change::Busy { session, text } if self.watching.contains(session) => {
                let since_ms = text.as_ref().and_then(|_| self.host.busy_since(session));
                Frame::Busy { session: session.clone(), text: text.clone(), since_ms }
            }
            Change::Asking | Change::PasswordAsk if self.is_device => self.host.asking_frame(),
            Change::Activity => Frame::Activity(self.host.activity()),
            Change::Simulators => Frame::Simulators { simulators: self.host.simulators() },
            Change::Canvas(canvas) if self.follows_canvases_of(&canvas.scope) => {
                self.canvases.insert(key_of(canvas), canvas.rev);
                Frame::Canvas { canvas: canvas.clone() }
            }
            Change::CanvasRemoved { scope, producer, id } if self.follows_canvases_of(scope) => {
                self.canvases.remove(&(scope.clone(), producer.clone(), id.clone()));
                Frame::CanvasRemoved { scope: scope.clone(), producer: producer.clone(), id: id.clone() }
            }
            Change::PreviewCommand { request_id, session, command } if follows => Frame::PreviewCommand {
                request_id: request_id.clone(),
                session: session.clone(),
                command: command.clone(),
            },
            Change::RexList(list) if follows => Frame::RexList(list.clone()),
            Change::Team(team) if follows => {
                if !self.takes.board_reads {
                    return self.tell_team(team.clone()).await;
                }
                Frame::Team(team.clone())
            }
            Change::BoardPost { root, post } if follows => Frame::BoardPost { root: root.clone(), post: post.clone() },
            Change::PluginHaptic(command) if follows => Frame::PluginHaptic(command.clone()),
            Change::PluginNotice(command) if follows => Frame::PluginNotice(command.clone()),
            Change::App { connection, request, act } if self.app == Some(*connection) => {
                Frame::App { request: request.clone(), act: act.clone() }
            }
            Change::PluginAudio { connection, command } if self.app == Some(*connection) => {
                Frame::PluginAudio(command.clone())
            }
            Change::Speech { connection, dictation, news } if self.app == Some(*connection) => {
                Frame::Speech { dictation: dictation.clone(), news: news.clone() }
            }
            _ => return Ok(()),
        };
        self.send_told(written, screen, || frame.clone()).await
    }

    /// Tells a client that connects what there is to know before it asks for anything.
    pub(super) async fn greet(&mut self) -> Result<()> {
        if self.is_device {
            self.send(&self.host.asking_frame()).await?;
        }
        self.send(&Frame::Activity(self.host.activity())).await?;
        self.send(&Frame::Simulators { simulators: self.host.simulators() }).await
    }

    /// Has the client follow the sessions of this host from `cursor` on, and gives where it stands then.
    pub(super) async fn follow_sessions(&mut self, cursor: Option<Seq>) -> Result<Seq> {
        self.shell_light = None;
        if self.tell_sessions(cursor).await? {
            self.tell_teams().await?;
        }
        Ok(self.shell.unwrap_or(Seq(0)))
    }

    /// Has the client follow the sessions of this host, telling it of few of them, `session` among them.
    pub(super) async fn follow_few_sessions(&mut self, session: Option<SessionId>) -> Result<Seq> {
        let snapshot = self.host.light_snapshot(session.as_ref())?;
        let seq = snapshot.seq();
        self.shell = Some(seq);
        self.shell_light = Some(session);
        self.send(&Frame::Event(snapshot)).await?;
        Ok(seq)
    }

    /// Has the client follow what goes on in `session` from `cursor` on, and gives where it stands then.
    pub(super) async fn watch(&mut self, session: SessionId, cursor: Option<Seq>) -> Result<Seq> {
        self.canvases.retain(|(scope, ..), _| scope.session_id() != Some(&session));
        let last = self.tell_session(&session, cursor).await?;
        self.watching.touch(session, last);
        Ok(last)
    }

    pub(super) fn unwatch(&mut self, session: &SessionId) {
        self.watching.remove(session);
    }

    /// Tells a client that missed some changes how everything stands that it follows.
    pub(super) async fn catch_up(&mut self, screen: Screen) -> Result<()> {
        if let Some(app) = self.app {
            self.host.app_missed(app);
        }
        match (self.shell, &self.shell_light) {
            (None, _) => {}
            (Some(_), Some(session)) => {
                let recent = self.host.recent_snapshot(session.as_ref(), 12, false)?;
                self.shell = Some(recent.seq());
                self.send(&Frame::Event(recent)).await?;
            }
            (heard, None) => {
                self.tell_sessions(heard).await?;
                self.tell_teams().await?;
                if let Some(list) = self.host.rex_list_told() {
                    self.send(&Frame::RexList(list)).await?;
                }
            }
        }
        self.greet().await?;
        self.send(&Frame::Settings(Box::new(self.host.settings_for(screen)))).await?;
        // One that was closed and opened again may have the number it had, so all are told again.
        let told = std::mem::take(&mut self.canvases);
        for (session, heard) in self.watching.snapshot() {
            let last = self.tell_session(&session, Some(heard)).await?;
            self.watching.touch(session, last);
        }
        let mut batch = Vec::new();
        self.tell_canvases(None, &mut batch).await?;
        self.write_out(&mut batch, true).await?;
        self.tell_canvases_gone(told).await
    }

    /// Tells the client what changed in the list of sessions since `cursor`: only the events after it
    /// when they are all still remembered, else all of it. Gives whether it was all.
    async fn tell_sessions(&mut self, cursor: Option<Seq>) -> Result<bool> {
        let (top, events) = self.host.shell_from(cursor).await?;
        self.shell = Some(top);
        let is_whole = matches!(events.first(), Some(Event::Snapshot { .. }));
        for event in events {
            self.send(&Frame::Event(event)).await?;
        }
        Ok(is_whole)
    }

    async fn tell_teams(&mut self) -> Result<()> {
        for team in self.host.active_teams().unwrap_or_default() {
            self.tell_team(Box::new(team)).await?;
        }
        Ok(())
    }

    /// Tells of `team`, which comes without posts. An older app takes the board only together with it.
    async fn tell_team(&mut self, mut team: Box<TeamSnapshot>) -> Result<()> {
        if !self.takes.board_reads
            && let Ok(Some(with_board)) = self.host.team_snapshot_for(&team.root, None)
        {
            *team = with_board;
        }
        self.send(&Frame::Team(team)).await
    }

    /// Tells the client how `session` stands: what came after `cursor`, what it is busy with, its
    /// canvases and its team. Gives the last that came.
    async fn tell_session(&mut self, session: &SessionId, cursor: Option<Seq>) -> Result<Seq> {
        let mut batch = Vec::new();
        let last = self.replay(session, cursor, &mut batch).await?;
        let busy = Frame::Busy {
            session: session.clone(),
            text: self.host.busy(session),
            since_ms: self.host.busy_since(session),
        };
        self.takes.encode(&busy, &mut batch)?;
        self.tell_canvases(Some(session), &mut batch).await?;
        let posts = if self.takes.board_reads { NO_POSTS } else { None };
        if let Ok(Some(team)) = self.host.team_snapshot_for(session, posts) {
            self.takes.encode(&Frame::Team(Box::new(team)), &mut batch)?;
        }
        self.write_out(&mut batch, true).await?;
        Ok(last)
    }

    /// Writes the canvases of this host, and of `session`, that the client was not told of as they are.
    async fn tell_canvases(&mut self, session: Option<&SessionId>, batch: &mut Vec<u8>) -> Result<()> {
        for canvas in self.host.canvases_for(session).unwrap_or_default() {
            if self.canvases.insert(key_of(&canvas), canvas.rev) != Some(canvas.rev) {
                self.takes.encode(&Frame::Canvas { canvas: Box::new(canvas) }, batch)?;
                if batch.len() >= REPLAY_FLUSH_BYTES {
                    self.write_out(batch, false).await?;
                }
            }
        }
        Ok(())
    }

    /// Tells the client of the canvases closed since it was `told` of them.
    async fn tell_canvases_gone(&mut self, told: HashMap<CanvasKey, u64>) -> Result<()> {
        let watched = self.watching.snapshot().into_iter().map(|(session, _)| Some(session));
        let mut open = HashSet::new();
        for session in watched.chain([None]) {
            // What cannot be read now is not gone.
            let Ok(canvases) = self.host.canvases_for(session.as_ref()) else {
                for (key, rev) in told {
                    self.canvases.entry(key).or_insert(rev);
                }
                return Ok(());
            };
            open.extend(canvases.iter().map(key_of));
        }
        for (scope, producer, id) in told.into_keys().filter(|key| !open.contains(key)) {
            if self.follows_canvases_of(&scope) {
                self.send(&Frame::CanvasRemoved { scope, producer, id }).await?;
            }
        }
        Ok(())
    }

    fn follows_canvases_of(&self, scope: &CanvasScope) -> bool {
        scope.session_id().is_none_or(|session| self.watching.contains(session))
    }

    /// Writes what came in `session` after `cursor` to `batch`, and gives the last that came.
    async fn replay(&mut self, session: &SessionId, cursor: Option<Seq>, batch: &mut Vec<u8>) -> Result<Seq> {
        let items = self.host.items_after(session, cursor).await?;
        let mut last = cursor.unwrap_or(Seq(0));
        if items.is_empty() {
            return Ok(last);
        }
        self.takes.encode(&Frame::Replay { session: session.clone(), finished: false }, batch)?;
        for timed in items {
            last = timed.seq;
            self.takes.encode(&timed.frame(session.clone()), batch)?;
            if batch.len() >= REPLAY_FLUSH_BYTES {
                self.write_out(batch, false).await?;
            }
        }
        self.takes.encode(&Frame::Replay { session: session.clone(), finished: true }, batch)?;
        Ok(last)
    }
}

fn key_of(canvas: &Canvas) -> CanvasKey {
    (canvas.scope.clone(), canvas.producer.clone(), canvas.id.clone())
}
