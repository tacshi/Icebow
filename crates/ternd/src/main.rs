//! `ternd`: Tern's daemon on a host.

use tern_proto::{Call, Hello, PROTOCOL};
use ternd::Config;

/// What macOS reads of a program with no bundle of its own (`packaging/macos`): who it is, and
/// why it asks to control another app, which an agent's commands do as the host's. Without it
/// macOS refuses them that without asking.
#[cfg(target_os = "macos")]
#[used]
#[unsafe(link_section = "__TEXT,__info_plist")]
static INFO: [u8; include_bytes!("../../../packaging/macos/host-Info.plist").len()] =
    *include_bytes!("../../../packaging/macos/host-Info.plist");

const USAGE: &str = "usage: ternd [serve | start | add <folder> | invite | pair <code> | name <name> | relay <public|off|address> | hello | --version]

  serve       run the host: answer this machine's Tern app, and devices paired with it, until stopped
  start       keep the host running with no terminal: started now, and on a Mac again at each
              login. What Tern's app does when it finds no host
  add         add a folder as a project on the host that is running. Nothing in it is touched
  invite      print a pairing code for a new device: 8 digits for one on this network, and a long
              code for a computer on another. Either works once, for five minutes
  pair        pair the host that is running with another computer, by the code that computer's
              `invite` or its Settings shows, its digits or its long code: each then sees the
              other's sessions
  name        give the host that is running the name its devices know it by. An empty name gives
              its machine's own back
  relay       choose how devices on other networks reach this host, from its next start: iroh's
              public relays (the default), a relay of your own by its address as tern-relay
              prints it, or none
  hello       print the first frame this daemon sends to a device
  --version   print the daemon's version and the protocol it speaks

A host starts `ternd tool` itself, for an agent: Tern's tools, over MCP. It starts
`ternd permissions` to find what the system allows a program it starts, which that prints.";

/// What a run that only prints should print.
fn answer(arguments: &[String]) -> Result<String, String> {
    let version = env!("CARGO_PKG_VERSION");
    match arguments {
        [flag] if flag == "--version" || flag == "-V" => Ok(format!("ternd {version} ({PROTOCOL})")),
        // As JSON, for the host that started it: a program of its own finds what it is allowed
        // as an agent's program would.
        [command] if command == "permissions" => {
            Ok(serde_json::to_string(&ternd::permissions()).expect("what is allowed is plain data"))
        }
        [command] if command == "hello" => {
            Ok(serde_json::to_string(&Hello::ours(version).named(tern_link::machine_name()))
                .expect("a hello is plain data"))
        }
        _ => Err(USAGE.to_owned()),
    }
}

/// Asks the host running on this machine for one thing, as its own screen would, and waits for
/// what `answered` makes of what comes back after the asking.
fn ask(call: Call, answered: impl Fn(&tern_client::Update) -> Option<String>) -> Result<String, String> {
    use tern_client::{Client, Link, Update};
    let (heard, updates) = std::sync::mpsc::channel();
    let client = Client::connect(tern_client::Host::Here(tern_link::home()), move |update| {
        let _ = heard.send(update);
    });
    let mut asked = false;
    loop {
        match updates.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(Update::Link(Link::Connected)) => asked = client.ask(call.clone()),
            Ok(Update::Link(Link::NoHost)) => {
                return Err("No Tern host is running here. Start one with: ternd start".into());
            }
            Ok(Update::Link(Link::Lost(why)) | Update::Refused(why)) => return Err(why),
            // What was there before the asking arrives first; what follows it is the answer.
            Ok(update) if asked => {
                if let Some(answer) = answered(&update) {
                    return Ok(answer);
                }
            }
            Ok(_) => {}
            Err(_) => return Err("The host did not answer.".into()),
        }
    }
}

/// Asks the host running on this machine to add `folder` as a project, as a device would.
fn add(folder: &str) -> Result<String, String> {
    // A path as the person wrote it, from where they stand.
    let folder = std::path::absolute(folder).map_err(|why| format!("{folder}: {why}"))?;
    ask(Call::AddProject { path: folder.to_string_lossy().into_owned() }, |update| match update {
        tern_client::Update::Projects(projects) => {
            projects.last().map(|added| format!("Added {} ({})", added.name, added.path))
        }
        _ => None,
    })
}

/// Tells the host running on this machine which relays to be reached through.
fn relay(relays: &str) -> Result<String, String> {
    ask(Call::SetRelays { relays: relays.to_owned() }, |update| match update {
        tern_client::Update::Relays(kept) => Some(format!("Relays: {kept}. Used when the host next starts.")),
        _ => None,
    })
}

/// Gives the host running on this machine the name its devices know it by.
fn name(name: &str) -> Result<String, String> {
    ask(Call::Set { key: "name".to_owned(), value: name.to_owned() }, |update| match update {
        tern_client::Update::Settings(settings) => Some(format!("This host is called {}.", settings.name)),
        _ => None,
    })
}

/// Pairs the host running on this machine with another computer, by that computer's code:
/// its digits, which may be given as two words, or its long code.
fn pair(code: &str) -> Result<String, String> {
    let name = tern_link::machine_name().unwrap_or_else(|| "Another computer".to_owned());
    let joined = tern_client::join(&tern_link::home(), code, &name, true)?;
    let other = joined.name.unwrap_or_else(|| "The other computer".to_owned());
    Ok(format!("{other} and this computer now see each other's sessions."))
}

/// Asks the host running on this machine for a pairing code, to give a new device: the digits
/// as a person reads them, and the long code under them.
fn invite() -> Result<String, String> {
    ask(Call::Invite {}, |update| match update {
        tern_client::Update::Invited(offered) => Some(format!(
            "{}\n\nOn another network, use this long code instead:\n{}",
            offered.code,
            offered.long.to_text()
        )),
        _ => None,
    })
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    // Tern's tools for the agent of one session, which the host named when it started the agent.
    if let [command, home, folder, session, id] = arguments.as_slice()
        && (command.as_str(), home.as_str(), session.as_str()) == ("tool", "--home", "--session")
    {
        ternd::serve_tools(std::path::Path::new(folder), id);
        return std::process::ExitCode::SUCCESS;
    }
    let told = match arguments.as_slice() {
        [command, folder] if command == "add" => Some(add(folder)),
        [command, relays] if command == "relay" => Some(relay(relays)),
        [command, code @ ..] if command == "pair" && !code.is_empty() => {
            // Pairing waits on the link's own runtime, which cannot be waited on from inside
            // this one: it waits on a thread of its own.
            let code = code.join(" ");
            Some(tokio::task::spawn_blocking(move || pair(&code)).await.unwrap_or_else(|why| Err(why.to_string())))
        }
        [command, called] if command == "name" => Some(name(called)),
        [command] if command == "invite" => Some(invite()),
        [command] if command == "start" => Some(ternd::keep_running().map_err(|why| format!("{why:#}"))),
        _ => None,
    };
    if let Some(told) = told {
        return match told {
            Ok(text) => {
                println!("{text}");
                std::process::ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("ternd: {why}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if arguments == ["serve"] {
        let config = Config::of_this_user();
        eprintln!("ternd: serving from {}", config.home.display());
        // Serving returns when the host is asked to stop, or cannot go on.
        return match ternd::serve(config).await {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(why) => {
                eprintln!("ternd: {why:#}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    match answer(&arguments) {
        Ok(text) => {
            println!("{text}");
            std::process::ExitCode::SUCCESS
        }
        Err(text) => {
            eprintln!("{text}");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(arguments: &[&str]) -> Result<String, String> {
        answer(&arguments.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn the_version_names_the_protocol() {
        assert_eq!(run(&["--version"]).unwrap(), format!("ternd {} (tern/2)", env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn the_hello_is_one_a_device_can_read() {
        let hello: Hello = serde_json::from_str(&run(&["hello"]).unwrap()).unwrap();
        assert_eq!((hello.lowest, hello.highest), (2, 2));
    }

    #[test]
    fn anything_else_explains_itself() {
        assert!(run(&[]).unwrap_err().contains("usage"));
        assert!(run(&["serve", "now"]).unwrap_err().starts_with("usage"));
        assert!(run(&["add"]).unwrap_err().contains("add <folder>"));
    }
}
