//! `mayflyd`: Mayfly's daemon on a host.

use mayfly_proto::{Call, Hello, PROTOCOL};
use mayflyd::Config;

const USAGE: &str = "usage: mayflyd [serve | add <folder> | invite | relay <public|off|address> | hello | --version]

  serve       run the host: answer this machine's Mayfly app, and devices paired with it, until stopped
  add         add a folder as a project on the host that is running. Nothing in it is touched
  invite      print a pairing code for a new device. It works once, for five minutes
  relay       choose how devices on other networks reach this host, from its next start: iroh's
              public relays (the default), a relay of your own by its address as mayfly-relay
              prints it, or none
  hello       print the first frame this daemon sends to a device
  --version   print the daemon's version and the protocol it speaks";

/// What a run that only prints should print.
fn answer(arguments: &[String]) -> Result<String, String> {
    let version = env!("CARGO_PKG_VERSION");
    match arguments {
        [flag] if flag == "--version" || flag == "-V" => Ok(format!("mayflyd {version} ({PROTOCOL})")),
        [command] if command == "hello" => {
            Ok(serde_json::to_string(&Hello::ours(version).named(mayfly_link::machine_name()))
                .expect("a hello is plain data"))
        }
        _ => Err(USAGE.to_owned()),
    }
}

/// Asks the host running on this machine for one thing, as its own screen would, and waits for
/// what `answered` makes of what comes back after the asking.
fn ask(call: Call, answered: impl Fn(&mayfly_client::Update) -> Option<String>) -> Result<String, String> {
    use mayfly_client::{Client, Link, Update};
    let (heard, updates) = std::sync::mpsc::channel();
    let client = Client::connect(mayfly_client::Host::Here(mayfly_link::socket(&mayfly_link::home())), move |update| {
        let _ = heard.send(update);
    });
    let mut asked = false;
    loop {
        match updates.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(Update::Link(Link::Connected)) => asked = client.ask(call.clone()),
            Ok(Update::Link(Link::NoHost)) => {
                return Err("No Mayfly host is running here. Start one with: mayflyd serve".into());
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
        mayfly_client::Update::Projects(projects) => {
            projects.last().map(|added| format!("Added {} ({})", added.name, added.path))
        }
        _ => None,
    })
}

/// Tells the host running on this machine which relays to be reached through.
fn relay(relays: &str) -> Result<String, String> {
    ask(Call::SetRelays { relays: relays.to_owned() }, |update| match update {
        mayfly_client::Update::Relays(kept) => Some(format!("Relays: {kept}. Used when the host next starts.")),
        _ => None,
    })
}

/// Asks the host running on this machine for a pairing code, to give a new device.
fn invite() -> Result<String, String> {
    ask(Call::Invite {}, |update| match update {
        mayfly_client::Update::Invited(code) => Some(code.clone()),
        _ => None,
    })
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let told = match arguments.as_slice() {
        [command, folder] if command == "add" => Some(add(folder)),
        [command, relays] if command == "relay" => Some(relay(relays)),
        [command] if command == "invite" => Some(invite()),
        _ => None,
    };
    if let Some(told) = told {
        return match told {
            Ok(text) => {
                println!("{text}");
                std::process::ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("mayflyd: {why}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if arguments == ["serve"] {
        let config = Config::of_this_user();
        eprintln!("mayflyd: serving from {}", config.home.display());
        // Serving returns when the host is asked to stop, or cannot go on.
        return match mayflyd::serve(config).await {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(why) => {
                eprintln!("mayflyd: {why:#}");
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
        assert_eq!(run(&["--version"]).unwrap(), format!("mayflyd {} (mayfly/1)", env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn the_hello_is_one_a_device_can_read() {
        let hello: Hello = serde_json::from_str(&run(&["hello"]).unwrap()).unwrap();
        assert_eq!((hello.lowest, hello.highest), (1, 1));
    }

    #[test]
    fn anything_else_explains_itself() {
        assert!(run(&[]).unwrap_err().contains("usage"));
        assert!(run(&["serve", "now"]).unwrap_err().starts_with("usage"));
        assert!(run(&["add"]).unwrap_err().contains("add <folder>"));
    }
}
