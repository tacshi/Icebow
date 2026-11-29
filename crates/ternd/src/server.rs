//! The control stream (`docs/protocol.md`), as the host speaks it to a device: to its own
//! screen at its door on this machine, and to a device it trusts over the link. One task per
//! connection.

use std::{collections::HashMap, sync::Arc};

use anyhow::{Result, bail};
use serde_json::{Value, json};
use tern_link::{Hears, LocalDoor, Says};
use tern_proto::{Answer, Call, DeviceId, Event, Frame, Hello, Reader, Seq, SessionId, agree, encode};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::broadcast::error::RecvError,
};

use crate::{
    errand::{self, Asked, Errands},
    host::{Change, Host, Screen},
    machine::permissions,
};

/// Answers the host's own screen at its door on this machine, until the task is dropped. The
/// door is also where Tern's own tools for an agent ask: the errands they start are kept
/// here, for as long as the door is open.
pub(crate) async fn accept(door: LocalDoor, host: Arc<Host>) -> Result<()> {
    let errands = Arc::new(Errands::default());
    door.answer(move |read, write| {
        let own = Connection {
            host: host.clone(),
            read,
            write,
            device: None,
            errands: Some(errands.clone()),
            reader: Reader::default(),
            shell: None,
            watching: HashMap::new(),
        };
        // A device that goes away mid-frame is ordinary; there is nobody left to tell.
        tokio::spawn(async move { drop(own.run().await) });
    })
    .await
}

/// Speaks the control stream with a device on the link until it goes: `device` is who it is
/// there. What only the host's own screen may ask, it is refused.
pub(crate) async fn serve(host: Arc<Host>, read: Hears, write: Says, device: DeviceId) -> Result<()> {
    let connection = Connection {
        host,
        read,
        write,
        device: Some(device),
        errands: None,
        reader: Reader::default(),
        shell: None,
        watching: HashMap::new(),
    };
    connection.run().await
}

/// A device counted as here for as long as this is kept.
struct Present<'a>(&'a Host, &'a DeviceId);

impl Drop for Present<'_> {
    fn drop(&mut self) {
        self.0.present(self.1, false);
    }
}

/// What arrived from a device: the two things a device says that a host acts on, and the rest.
enum Incoming {
    Hello(Hello),
    /// A call, kept apart: what is said to start a session is far larger than the rest.
    Asked {
        id: u64,
        call: Box<Call>,
    },
    /// A frame that is the host's to send, not a device's.
    Other,
    /// JSON that is no frame this build knows.
    Unknown(Value),
    Closed,
}

struct Connection {
    host: Arc<Host>,
    read: Hears,
    write: Says,
    /// Who the device is on the link. The host's own screen is nobody there.
    device: Option<DeviceId>,
    /// The errands this host's agents have started, at the host's own door.
    errands: Option<Arc<Errands>>,
    reader: Reader,
    /// Where the device's sessions list stands, once it has subscribed.
    shell: Option<Seq>,
    /// The sessions the device watches, and the last item it has of each.
    watching: HashMap<SessionId, Seq>,
}

impl Connection {
    async fn send(&mut self, frame: &Frame) -> Result<()> {
        self.write.write_all(&encode(&serde_json::to_value(frame)?)).await?;
        Ok(())
    }

    /// The next frame. Safe to drop half way: what was read stays in the reader.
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
        // A device shows its host by the name this machine's owner gave it.
        let ours = Hello::ours(env!("CARGO_PKG_VERSION")).named(self.host.name());
        let Incoming::Hello(theirs) = Self::next(&mut self.read, &mut self.reader).await? else {
            return self.send(&Frame::Bye { reason: "This host expected a hello first.".into() }).await;
        };
        self.send(&Frame::Hello(ours.clone())).await?;
        if agree(&ours, &theirs).is_none() {
            let reason = "This app and this host speak different versions of Tern. Update the older one.";
            return self.send(&Frame::Bye { reason: reason.into() }).await;
        }
        // Listening starts before any snapshot is taken, so no change can fall between the two.
        let mut changes = self.host.listen();
        // A device on the link is here from its hello until its connection ends.
        let (host, device) = (self.host.clone(), self.device.clone());
        let _present = device.as_ref().map(|device| {
            host.present(device, true);
            Present(&host, device)
        });
        // A device on the link is told where the host can be reached now, once the host can say
        // (it may wait a few seconds for its relay), without holding up what the device asks.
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
                        // A request from a newer app still gets an answer, so it does not wait for one.
                        if let (Some("req"), Some(id)) = (value["frame"].as_str(), value["id"].as_u64()) {
                            let answer = Answer::Error("This host does not know that request. It may need updating.".into());
                            self.send(&Frame::Res { id, answer }).await?;
                        }
                    }
                    Incoming::Hello(_) | Incoming::Other => {}
                },
                change = changes.recv() => match change {
                    Ok(change) => self.pass_on(change).await?,
                    // The device fell behind and changes were dropped: bring it level again.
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
                // A device already at this place has nothing to catch up on.
                if cursor != Some(seq) {
                    self.send(&Frame::Event(snapshot)).await?;
                }
                Ok(json!({ "seq": seq }))
            }
            Call::Watch { session, cursor } => {
                let mut last = cursor.unwrap_or(Seq(0));
                for (seq, item) in self.host.items_after(&session, cursor)? {
                    last = seq;
                    self.send(&Frame::Item { session: session.clone(), seq, item }).await?;
                }
                self.watching.insert(session, last);
                Ok(json!({ "seq": last }))
            }
            // The session, and the turn begun there or what it is held as.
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
                // It waits for git, so it runs off the threads that answer devices.
                let (host, screen) = (self.host.clone(), self.screen());
                tokio::task::spawn_blocking(move || host.open_in(&session, &opener, screen)).await??;
                Ok(Value::Null)
            }
            Call::Stop { session } => self.host.stop(&session).map(|()| Value::Null),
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
                self.own_screen("A host's settings are changed")?;
                self.host.set(&key, &value)?;
                // Another agent may take the turns now: what it offers is found out if unknown.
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
                // The system's question and its settings open on this machine's screen.
                tokio::task::spawn_blocking(move || permissions::ask(&permission)).await??;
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
                // Only a device on the link is another computer's screen.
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
        }
    }

    /// Whose screen this is: the host's own, at its socket, or a device's over the link.
    fn screen(&self) -> Screen {
        if self.device.is_some() { Screen::Elsewhere } else { Screen::Own }
    }

    /// The errands of this host, for the tools an agent calls on the host's own machine. A
    /// device elsewhere asks another computer itself, if it is paired with it.
    fn errands(&self) -> Result<Arc<Errands>> {
        match &self.errands {
            Some(errands) => Ok(errands.clone()),
            None => bail!("An agent passes work to another session from the machine its host is on."),
        }
    }

    /// Which devices a host trusts, how it is reached and what was chosen for it are for its
    /// own screen to change: `what` says which, for a device elsewhere that asks. Every device
    /// may see them.
    fn own_screen(&self, what: &str) -> Result<()> {
        if self.screen() == Screen::Elsewhere {
            bail!("{what} on the host's own screen.")
        }
        Ok(())
    }

    /// Sends a change on if the device asked for its kind and does not have it yet.
    async fn pass_on(&mut self, change: Change) -> Result<()> {
        match change {
            // A device that is no longer trusted hears nothing more.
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
            Change::Item { session, seq, item } => {
                if self.watching.get(&session).is_some_and(|heard| seq > *heard) {
                    self.watching.insert(session.clone(), seq);
                    self.send(&Frame::Item { session, seq, item }).await?;
                }
            }
            Change::Saying { session, text } => {
                if self.watching.contains_key(&session) {
                    self.send(&Frame::Saying { session, text }).await?;
                }
            }
        }
        Ok(())
    }

    /// After changes were dropped: the whole list again, and each watched session's missing items.
    async fn catch_up(&mut self) -> Result<()> {
        if self.shell.is_some() {
            let snapshot: Event = self.host.snapshot()?;
            self.shell = Some(snapshot.seq());
            self.send(&Frame::Event(snapshot)).await?;
        }
        for (session, heard) in self.watching.clone() {
            for (seq, item) in self.host.items_after(&session, Some(heard))? {
                self.watching.insert(session.clone(), seq);
                self.send(&Frame::Item { session: session.clone(), seq, item }).await?;
            }
        }
        Ok(())
    }
}
