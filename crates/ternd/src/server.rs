use std::{collections::HashMap, sync::Arc};

use anyhow::{Result, bail};
use serde_json::{Value, json};
use tern_link::{Hears, LocalDoor, Says};
use tern_proto::{
    Answer, Bytes, Call, DeviceId, Event, Frame, Hello, Reader, Seq, SessionId, Shell, TerminalId, agree, encode,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{
        broadcast::{self, error::RecvError},
        mpsc,
    },
    task::JoinHandle,
};

use crate::{
    errand::{self, Asked, Errands},
    host::{Change, Host, Screen},
    machine::terminals::{Out, Terminals},
    machine::{
        permissions,
        screen::{self, Act},
    },
    permit, projects,
};

const SENT_AT_ONCE: usize = 256 * 1024;

struct Following {
    output: mpsc::UnboundedSender<Frame>,
    heard: mpsc::UnboundedReceiver<Frame>,
    tasks: HashMap<TerminalId, JoinHandle<()>>,
}

impl Default for Following {
    fn default() -> Self {
        let (output, heard) = mpsc::unbounded_channel();
        Self { output, heard, tasks: HashMap::new() }
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        self.tasks.values().for_each(JoinHandle::abort);
    }
}

impl Following {
    fn follow(&mut self, terminals: Arc<Terminals>, id: TerminalId) -> Result<()> {
        let mut watch = terminals.watch(&id)?;
        let output = self.output.clone();
        let task = tokio::spawn({
            let id = id.clone();
            async move {
                let frame = |data, fresh| Frame::Output { terminal: id.clone(), data: Bytes(data), fresh };
                if output.send(frame(std::mem::take(&mut watch.replay), true)).is_err() {
                    return;
                }
                loop {
                    let mut data = match watch.heard.recv().await {
                        Ok(Out::Data(data)) => data.to_vec(),
                        Ok(Out::Ended) => continue,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            let Ok(again) = terminals.watch(&id) else { return };
                            watch = again;
                            if output.send(frame(std::mem::take(&mut watch.replay), true)).is_err() {
                                return;
                            }
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => return,
                    };
                    while data.len() < SENT_AT_ONCE {
                        match watch.heard.try_recv() {
                            Ok(Out::Data(more)) => data.extend_from_slice(&more),
                            _ => break,
                        }
                    }
                    if output.send(frame(data, false)).is_err() {
                        return;
                    }
                }
            }
        });
        if let Some(before) = self.tasks.insert(id, task) {
            before.abort();
        }
        Ok(())
    }

    async fn next(&mut self) -> Option<Frame> {
        self.heard.recv().await
    }

    fn stop(&mut self, id: &TerminalId) {
        if let Some(task) = self.tasks.remove(id) {
            task.abort();
        }
    }

    fn forget_closed(&mut self, open: &[Shell]) {
        self.tasks.retain(|id, task| {
            let kept = open.iter().any(|shell| &shell.id == id);
            if !kept {
                task.abort();
            }
            kept
        });
    }
}

pub(crate) async fn accept(door: LocalDoor, host: Arc<Host>, terminals: Arc<Terminals>) -> Result<()> {
    let errands = Arc::new(Errands::default());
    door.answer(move |read, write| {
        let own = Connection {
            host: host.clone(),
            terminals: terminals.clone(),
            read,
            write,
            device: None,
            errands: Some(errands.clone()),
            reader: Reader::default(),
            shell: None,
            watching: HashMap::new(),
            following: Following::default(),
        };
        tokio::spawn(async move { drop(own.run().await) });
    })
    .await
}

pub(crate) async fn serve(
    host: Arc<Host>,
    terminals: Arc<Terminals>,
    read: Hears,
    write: Says,
    device: DeviceId,
) -> Result<()> {
    let connection = Connection {
        host,
        terminals,
        read,
        write,
        device: Some(device),
        errands: None,
        reader: Reader::default(),
        shell: None,
        watching: HashMap::new(),
        following: Following::default(),
    };
    connection.run().await
}

struct Present<'a>(&'a Host, &'a DeviceId);

impl Drop for Present<'_> {
    fn drop(&mut self) {
        self.0.present(self.1, false);
    }
}

enum Incoming {
    Hello(Hello),
    Asked { id: u64, call: Box<Call> },
    Other,
    Unknown(Value),
    Closed,
}

struct Connection {
    host: Arc<Host>,
    terminals: Arc<Terminals>,
    read: Hears,
    write: Says,
    device: Option<DeviceId>,
    errands: Option<Arc<Errands>>,
    reader: Reader,
    shell: Option<Seq>,
    watching: HashMap<SessionId, Seq>,
    following: Following,
}

impl Connection {
    async fn send(&mut self, frame: &Frame) -> Result<()> {
        self.write.write_all(&encode(&serde_json::to_value(frame)?)).await?;
        Ok(())
    }

    async fn next(read: &mut Hears, reader: &mut Reader) -> Result<Incoming> {
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(value) = reader.next_frame()? {
                return Ok(match serde_json::from_value(value.clone()) {
                    Ok(Frame::Hello(hello)) => Incoming::Hello(hello),
                    Ok(Frame::Req { id, call }) => Incoming::Asked { id, call: Box::new(call) },
                    Ok(_) => Incoming::Other,
                    Err(_) => Incoming::Unknown(value),
                });
            }
            let n = read.read(&mut chunk).await?;
            if n == 0 {
                return Ok(Incoming::Closed);
            }
            reader.feed(&chunk[..n]);
        }
    }

    async fn run(mut self) -> Result<()> {
        let home = projects::canonical_home().map(|home| home.to_string_lossy().into_owned());
        let ours = Hello { name: self.host.name(), home, ..Hello::ours(env!("CARGO_PKG_VERSION")) }
            .showing_screen(screen::SHOWN);
        let Incoming::Hello(theirs) = Self::next(&mut self.read, &mut self.reader).await? else {
            return self.send(&Frame::Bye { reason: "This host expected a hello first.".into() }).await;
        };
        self.send(&Frame::Hello(ours.clone())).await?;
        if agree(&ours, &theirs).is_none() {
            let reason = "This app and this host speak different versions of Tern. Update the older one.";
            return self.send(&Frame::Bye { reason: reason.into() }).await;
        }
        let mut changes = self.host.listen();
        let mut listing = self.terminals.listen();
        let (host, device) = (self.host.clone(), self.device.clone());
        let _present = device.as_ref().map(|device| {
            host.present(device, true);
            Present(&host, device)
        });
        if device.is_some() && host.asking() {
            self.send(&Frame::Asking { asking: true }).await?;
        }
        let (tell, mut told) = tokio::sync::oneshot::channel();
        let mut telling = false;
        if device.is_some()
            && let Some(whereabouts) = host.whereabouts()
        {
            telling = true;
            tokio::spawn(async move {
                if let Some(reach) = whereabouts.await {
                    let _ = tell.send(reach);
                }
            });
        }
        loop {
            tokio::select! {
                reach = &mut told, if telling => {
                    telling = false;
                    if let Ok(reach) = reach {
                        self.send(&Frame::Reach { reach }).await?;
                    }
                }
                incoming = Self::next(&mut self.read, &mut self.reader) => match incoming? {
                    Incoming::Closed => return Ok(()),
                    Incoming::Asked { id, call } => {
                        let answer = match self.answer(*call).await {
                            Ok(value) => Answer::Ok(value),
                            Err(why) => Answer::Error(why.to_string()),
                        };
                        self.send(&Frame::Res { id, answer }).await?;
                    }
                    Incoming::Unknown(value) => {
                        if let (Some("req"), Some(id)) = (value["frame"].as_str(), value["id"].as_u64()) {
                            let answer = Answer::Error("This host does not know that request. It may need updating.".into());
                            self.send(&Frame::Res { id, answer }).await?;
                        }
                    }
                    Incoming::Hello(_) | Incoming::Other => {}
                },
                output = self.following.next() => {
                    if let Some(output) = output {
                        self.send(&output).await?;
                    }
                }
                listed = listing.recv() => match listed {
                    Ok(terminals) => self.listed(terminals).await?,
                    Err(RecvError::Lagged(_)) => self.listed(self.terminals.list()).await?,
                    Err(RecvError::Closed) => {}
                },
                change = changes.recv() => match change {
                    Ok(change) => self.pass_on(change).await?,
                    Err(RecvError::Lagged(_)) => self.catch_up().await?,
                    Err(RecvError::Closed) => return Ok(()),
                },
            }
        }
    }

    async fn answer(&mut self, call: Call) -> Result<Value> {
        match call {
            Call::Subscribe { cursor } => {
                let snapshot = self.host.snapshot()?;
                let seq = snapshot.seq();
                self.shell = Some(seq);
                if cursor != Some(seq) {
                    self.send(&Frame::Event(snapshot)).await?;
                }
                Ok(json!({ "seq": seq }))
            }
            Call::Watch { session, cursor } => {
                let mut last = cursor.unwrap_or(Seq(0));
                for timed in self.host.items_after(&session, cursor)? {
                    last = timed.seq;
                    self.send(&timed.frame(session.clone())).await?;
                }
                self.watching.insert(session, last);
                Ok(json!({ "seq": last }))
            }
            Call::Send(said) => Ok(self.host.send(&said, self.screen())?.answer()),
            Call::Describe { session } => self.host.describe(&session),
            Call::Prefer { session, option, value } => {
                self.host.prefer(&session, &option, &value).map(|()| Value::Null)
            }
            Call::Withdraw { session, held } => self.host.withdraw(&session, &held).map(|()| Value::Null),
            Call::Release { session } => {
                if !self.host.release(&session)? {
                    bail!("Nothing is waiting to be sent there, or it is still running.")
                }
                Ok(Value::Null)
            }
            Call::Attached { session } => {
                let base = self.host.open_attached(&session)?;
                Ok(json!({ "attached": self.host.attached_files(&session), "from": base, "by": session }))
            }
            Call::Attach { id, name, at, data } => self.host.attach(id.as_deref(), &name, at, &data.0),
            Call::Settle { session } => self.host.settle_seen(&session).map(|()| Value::Null),
            Call::Archive { session, archived } => self.host.archive(&session, archived).map(|()| Value::Null),
            Call::WatchCi { session, watch } => self.host.answer_ci(&session, watch).map(|()| Value::Null),
            Call::Choose { session, request, choice } => {
                self.host.choose(&session, &request, &choice).map(|()| Value::Null)
            }
            Call::Open { session } => {
                let screen = self.screen();
                let url = self.host.open_changes(&session, screen)?;
                let (openers, opener) = (self.host.openers(screen), self.host.opener(screen));
                Ok(json!({ "url": url, "of": session, "openers": openers, "opener": opener }))
            }
            Call::OpenIn { session, opener } => {
                let (host, screen) = (self.host.clone(), self.screen());
                tokio::task::spawn_blocking(move || host.open_in(&session, &opener, screen)).await??;
                Ok(Value::Null)
            }
            Call::Stop { session } => self.host.stop(&session).map(|()| Value::Null),
            Call::Fork { session, before } => self.host.fork(&session, before).await,
            Call::Rewind { session, to, then } => self.host.rewind(&session, to, then, self.screen()).await,
            Call::TaskOutput { session, task } => self.host.task_output(&session, &task),
            Call::Find { session, projects, query } => self.host.find(session.as_ref(), &projects, query).await,
            Call::Patch { session, turn } => self.host.patched(&session, turn).await,
            Call::Draw { session, title, svg } => {
                self.errands()?;
                self.host.draw(&session, &title, &svg)
            }
            Call::StopTask { session, task } => self.host.stop_task(&session, &task).map(|()| Value::Null),
            Call::Need { session, permission, why, wait } => {
                self.errands()?;
                Ok(json!({ "told": permit::need(&self.host, &session, &permission, &why, wait).await? }))
            }
            Call::Invite {} => {
                self.own_screen("Devices are added and removed")?;
                let mut answer = self.host.invite().await?;
                answer["devices"] = json!(self.host.devices()?);
                Ok(answer)
            }
            Call::Devices {} => Ok(json!({ "devices": self.host.devices()? })),
            Call::RemoveDevice { device } => {
                self.own_screen("Devices are added and removed")?;
                self.host.remove_device(&device)?;
                Ok(json!({ "devices": self.host.devices()? }))
            }
            Call::NameDevice { device, name } => {
                self.own_screen("Devices are added and removed")?;
                self.host.name_device(&device, &name)?;
                Ok(json!({ "devices": self.host.devices()? }))
            }
            Call::SetRelays { relays } => {
                self.own_screen("A host's settings are changed")?;
                self.host.set_relays(&relays)?;
                Ok(json!({ "relays": relays }))
            }
            Call::Trust { device, name } => {
                self.own_screen("Devices are added and removed")?;
                self.host.trust_device(&device, &name)?;
                Ok(json!({ "devices": self.host.devices()? }))
            }
            Call::Settings {} => {
                self.host.look_for_agents();
                Ok(json!({ "settings": self.host.settings() }))
            }
            Call::Set { key, value } => {
                self.host.set(&key, &value, self.screen())?;
                if key == "agent" || key == "command" {
                    self.host.probe_agents();
                }
                Ok(json!({ "settings": self.host.settings() }))
            }
            Call::InstallAgent { agent } => {
                self.own_screen("Agents are installed")?;
                self.host.install_agent(&agent)?;
                Ok(json!({ "settings": self.host.settings() }))
            }
            Call::UpdateAgents {} => {
                self.own_screen("Agents are updated")?;
                self.host.update_agents();
                Ok(json!({ "settings": self.host.settings() }))
            }
            Call::Permissions {} => Ok(json!({ "permissions": permissions::stand(self.host.program()).await })),
            Call::Allow { permission } => {
                self.own_screen("What the system allows is asked for")?;
                permissions::ask(permission).await?;
                Ok(json!({ "permissions": permissions::stand(self.host.program()).await }))
            }
            Call::Reach {} => {
                self.own_screen("Where a host is reached is asked")?;
                self.host.reach().await
            }
            Call::Introduce { host, device, name } => {
                let Some(asking) = &self.device else {
                    bail!("This computer\u{2019}s own screen sees its computers already.")
                };
                self.host.introduce(asking, &host, &device, &name).await?;
                Ok(json!({ "introduced": host }))
            }
            Call::Vouch { device, name, of } => {
                let Some(asking) = &self.device else { bail!("Only another computer vouches for a device.") };
                self.host.vouch(asking, &device, &name, &of)?;
                Ok(json!({ "vouched": device }))
            }
            Call::Disown { of } => {
                let Some(asking) = &self.device else { bail!("Only another computer takes back a device.") };
                self.host.disown(asking, &of)?;
                Ok(Value::Null)
            }
            Call::Join { host, reach, name } => {
                let Some(asking) = &self.device else { bail!("A host's own screen has no other host to bring.") };
                Ok(json!({ "screen": self.host.join(asking, &host, &reach, &name)?, "name": self.host.name() }))
            }
            Call::Files { session } => {
                let base = self.host.open_files(&session)?;
                Ok(json!({ "handed": self.host.handed_files(&session), "from": base, "by": session }))
            }
            Call::Computers {} => Ok(json!({ "computers": self.host.computers() })),
            Call::Unasked { host, unasked } => {
                self.own_screen("Which computers a host\u{2019}s agents may ask is chosen")?;
                self.host.set_unasked(&host, unasked)?;
                Ok(json!({ "computers": self.host.computers() }))
            }
            Call::Errand { session, computer, text, to, folders, agent, wait } => {
                let errands = self.errands()?;
                let asked = Asked { computer, to, folders, agent, text };
                let errand = errands.ask(&self.host, &session, asked)?;
                Ok(json!({ "errand": errands.standing(&errand, wait).await? }))
            }
            Call::Survey {} => {
                self.errands()?;
                Ok(json!({ "computers": errand::survey(&self.host).await }))
            }
            Call::AwaitErrand { errand, wait } => {
                Ok(json!({ "errand": self.errands()?.standing(&errand, wait).await? }))
            }
            Call::AddProject { path } => self.host.add_project(&path).map(|()| Value::Null),
            Call::Folders { path } => Ok(json!({ "listing": self.host.list_folders(path).await? })),
            Call::RemoveProject { project } => self.host.remove_project(&project).map(|()| Value::Null),
            Call::Look { display, view, width } => self.on_screen(Act::Look { display, view, width })?.await,
            Call::Click { display, x, y } => self.on_screen(Act::Click { display, x, y })?.await,
            Call::Type { text } => self.on_screen(Act::Type(text))?.await,
            Call::Press { key } => self.on_screen(Act::Press(key))?.await,
            Call::Terminals {} => Ok(json!({ "terminals": self.terminals.list() })),
            Call::OpenTerminal { session, projects, size, tag } => {
                let folder = self.host.shell_folder(session.as_ref(), &projects)?;
                let terminals = self.terminals.clone();
                let opened = tokio::task::spawn_blocking(move || terminals.open(&folder, session, size)).await??;
                self.following.follow(self.terminals.clone(), opened.id.clone())?;
                Ok(json!({ "terminal": opened, "tag": tag }))
            }
            Call::Run { session, command, size, tag } => {
                let opened = self.host.run(&session, &command, size, self.screen()).await?;
                self.following.follow(self.terminals.clone(), opened.id.clone())?;
                Ok(json!({ "terminal": opened, "tag": tag }))
            }
            Call::AttachTerminal { terminal } => {
                self.following.follow(self.terminals.clone(), terminal)?;
                Ok(Value::Null)
            }
            Call::DetachTerminal { terminal } => {
                self.following.stop(&terminal);
                Ok(Value::Null)
            }
            Call::Input { terminal, data } => self.terminals.input(&terminal, &data.0).map(|()| Value::Null),
            Call::Resize { terminal, size } => self.terminals.resize(&terminal, size).map(|()| Value::Null),
            Call::CloseTerminal { terminal } => {
                self.following.stop(&terminal);
                self.terminals.close(&terminal).map(|()| Value::Null)
            }
        }
    }

    async fn listed(&mut self, terminals: Vec<Shell>) -> Result<()> {
        self.following.forget_closed(&terminals);
        self.send(&Frame::Terminals { terminals }).await
    }

    fn on_screen(&self, act: Act) -> Result<impl Future<Output = Result<Value>> + use<>> {
        if self.screen() == Screen::Own {
            bail!("A computer\u{2019}s screen is shown to a device elsewhere, not to the computer itself.")
        }
        Ok(async move { Ok(screen::act(act).await?.map_or(Value::Null, |picture| json!({ "picture": picture }))) })
    }

    fn screen(&self) -> Screen {
        if self.device.is_some() { Screen::Elsewhere } else { Screen::Own }
    }

    fn errands(&self) -> Result<Arc<Errands>> {
        match &self.errands {
            Some(errands) => Ok(errands.clone()),
            None => bail!("An agent passes work to another session from the machine its host is on."),
        }
    }

    fn own_screen(&self, what: &str) -> Result<()> {
        if self.screen() == Screen::Elsewhere {
            bail!("{what} on the host's own screen.")
        }
        Ok(())
    }

    async fn pass_on(&mut self, change: Change) -> Result<()> {
        match change {
            Change::Untrusted(device) => {
                if self.device.as_ref() == Some(&device) {
                    let _ = self.send(&Frame::Bye { reason: "This device was removed from the host.".into() }).await;
                    bail!("the device was removed")
                }
            }
            Change::Settings => {
                let settings = self.host.settings();
                self.send(&Frame::Settings(settings)).await?;
            }
            Change::Shell(event) => {
                if self.shell.is_some_and(|heard| event.seq() > heard) {
                    self.shell = Some(event.seq());
                    self.send(&Frame::Event(event)).await?;
                }
            }
            Change::Item { session, timed } => {
                if self.watching.get(&session).is_some_and(|heard| timed.seq > *heard) {
                    self.watching.insert(session.clone(), timed.seq);
                    self.send(&timed.frame(session)).await?;
                }
            }
            Change::Saying { session, text } => {
                if self.watching.contains_key(&session) {
                    self.send(&Frame::Saying { session, text }).await?;
                }
            }
            Change::Asking(asking) => {
                if self.device.is_some() {
                    self.send(&Frame::Asking { asking }).await?;
                }
            }
        }
        Ok(())
    }

    async fn catch_up(&mut self) -> Result<()> {
        if self.shell.is_some() {
            let snapshot: Event = self.host.snapshot()?;
            self.shell = Some(snapshot.seq());
            self.send(&Frame::Event(snapshot)).await?;
        }
        for (session, heard) in self.watching.clone() {
            for timed in self.host.items_after(&session, Some(heard))? {
                self.watching.insert(session.clone(), timed.seq);
                self.send(&timed.frame(session.clone())).await?;
            }
        }
        Ok(())
    }
}
