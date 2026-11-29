//! The control stream (`docs/protocol.md`), as the host speaks it to a device: to its own
//! screen at its door on this machine, and to a device it trusts over the link. One task per
//! connection.

use std::{collections::HashMap, sync::Arc};

use anyhow::{Result, bail};
use serde_json::{Value, json};
use tern_link::{Hears, LocalDoor, Says};
use tern_proto::{Answer, Call, DeviceId, Event, Frame, Hello, Reader, Seq, WorkId, agree, encode};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::broadcast::error::RecvError,
};

use crate::{
    errand::Errands,
    host::{Change, Host, Said, Screen},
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
    Asked {
        id: u64,
        call: Call,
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
    /// Where the device's Works list stands, once it has subscribed.
    shell: Option<Seq>,
    /// The Works the device watches, and the last item it has of each.
    watching: HashMap<WorkId, Seq>,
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
                    Ok(Frame::Req { id, call }) => Incoming::Asked { id, call },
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
        loop {
            tokio::select! {
                incoming = Self::next(&mut self.read, &mut self.reader) => match incoming? {
                    Incoming::Closed => return Ok(()),
                    Incoming::Asked { id, call } => {
                        let answer = match self.answer(call).await {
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
            Call::Watch { work, cursor } => {
                let mut last = cursor.unwrap_or(Seq(0));
                for (seq, item) in self.host.items_after(&work, cursor)? {
                    last = seq;
                    self.send(&Frame::Item { work: work.clone(), seq, item }).await?;
                }
                self.watching.insert(work, last);
                Ok(json!({ "seq": last }))
            }
            Call::Send { text, projects, work, about, files, mentions, brought, chosen } => {
                let said = Said {
                    text: &text,
                    projects: &projects,
                    work: work.as_ref(),
                    about: about.as_deref(),
                    files: &files,
                    mentions: &mentions,
                    brought: &brought,
                    chosen: &chosen,
                };
                Ok(json!({ "work": self.host.send(&said, self.screen())? }))
            }
            Call::Describe { work } => self.host.describe(&work),
            Call::Prefer { work, option, value } => self.host.prefer(&work, &option, &value).map(|()| Value::Null),
            Call::Withdraw { work, held } => self.host.withdraw(&work, &held).map(|()| Value::Null),
            Call::Release { work } => {
                if !self.host.release(&work)? {
                    bail!("Nothing is waiting to be sent there, or it is still running.")
                }
                Ok(Value::Null)
            }
            Call::Attached { work } => {
                let base = self.host.open_attached(&work)?;
                Ok(json!({ "attached": self.host.attached_files(&work), "from": base, "by": work }))
            }
            Call::Attach { id, name, at, data } => self.host.attach(id.as_deref(), &name, at, &data.0),
            Call::Settle { work } => self.host.settle_seen(&work).map(|()| Value::Null),
            Call::Choose { work, request, choice } => self.host.choose(&work, &request, &choice).map(|()| Value::Null),
            Call::Open { work } => {
                let screen = self.screen();
                let url = self.host.open_changes(&work, screen)?;
                let (openers, opener) = (self.host.openers(screen), self.host.opener(screen));
                Ok(json!({ "url": url, "of": work, "openers": openers, "opener": opener }))
            }
            Call::OpenIn { work, opener } => {
                // It waits for git, so it runs off the threads that answer devices.
                let (host, screen) = (self.host.clone(), self.screen());
                tokio::task::spawn_blocking(move || host.open_in(&work, &opener, screen)).await??;
                Ok(Value::Null)
            }
            Call::Stop { work } => self.host.stop(&work).map(|()| Value::Null),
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
            Call::Reach {} => {
                self.own_screen("Where a host is reached is asked")?;
                self.host.reach().await
            }
            Call::Join { host, reach, name } => {
                // Only a device on the link is another computer's screen.
                let Some(asking) = &self.device else { bail!("A host's own screen has no other host to bring.") };
                Ok(json!({ "screen": self.host.join(asking, &host, &reach, &name)?, "name": self.host.name() }))
            }
            Call::Files { work } => {
                let base = self.host.open_files(&work)?;
                Ok(json!({ "handed": self.host.handed_files(&work), "from": base, "by": work }))
            }
            Call::Computers {} => Ok(json!({ "computers": self.host.computers() })),
            Call::Unasked { host, unasked } => {
                self.own_screen("Which computers a host\u{2019}s agents may ask is chosen")?;
                self.host.set_unasked(&host, unasked)?;
                Ok(json!({ "computers": self.host.computers() }))
            }
            Call::Errand { work, computer, text, wait } => {
                let errands = self.errands()?;
                let errand = errands.ask(&self.host, &work, &computer, &text)?;
                Ok(json!({ "errand": errands.standing(&errand, wait).await? }))
            }
            Call::AwaitErrand { errand, wait } => {
                Ok(json!({ "errand": self.errands()?.standing(&errand, wait).await? }))
            }
            Call::AddProject { path } => self.host.add_project(&path).map(|()| Value::Null),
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
            None => bail!("An agent asks another computer from the machine its host is on."),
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
            Change::Item { work, seq, item } => {
                if self.watching.get(&work).is_some_and(|heard| seq > *heard) {
                    self.watching.insert(work.clone(), seq);
                    self.send(&Frame::Item { work, seq, item }).await?;
                }
            }
        }
        Ok(())
    }

    /// After changes were dropped: the whole list again, and each watched Work's missing items.
    async fn catch_up(&mut self) -> Result<()> {
        if self.shell.is_some() {
            let snapshot: Event = self.host.snapshot()?;
            self.shell = Some(snapshot.seq());
            self.send(&Frame::Event(snapshot)).await?;
        }
        for (work, heard) in self.watching.clone() {
            for (seq, item) in self.host.items_after(&work, Some(heard))? {
                self.watching.insert(work.clone(), seq);
                self.send(&Frame::Item { work: work.clone(), seq, item }).await?;
            }
        }
        Ok(())
    }
}
