use gannet_proto::{Call, Hello, PROTOCOL};
use gannetd::Config;

#[cfg(target_os = "macos")]
#[used]
#[unsafe(link_section = "__TEXT,__info_plist")]
static INFO: [u8; include_bytes!("../../../packaging/macos/host-Info.plist").len()] =
    *include_bytes!("../../../packaging/macos/host-Info.plist");

const USAGE: &str = "usage: gannetd [serve | start | add <folder> | invite | pair <code> | name <name> | relay <public|off|address> | hello | --version]

  serve       run the host: answer this machine's Gannet app, and devices paired with it, until stopped
  start       keep the host running with no terminal: started now, and on a Mac again at each
              login. What Gannet's app does when it finds no host
  add         add a folder as a project on the host that is running. Nothing in it is touched
  invite      print a pairing code for a new device: 8 digits for one on this network, and a long
              code for a computer on another. Either works once, for five minutes
  pair        pair the host that is running with another computer, by the code that computer's
              `invite` or its Settings shows, its digits or its long code: each then sees the
              other's sessions
  name        give the host that is running the name its devices know it by. An empty name gives
              its machine's own back
  relay       choose how devices on other networks reach this host, from its next start: iroh's
              public relays (the default), a relay of your own by its address as gannet-relay
              prints it, or none
  hello       print the first frame this daemon sends to a device
  --version   print the daemon's version and the protocol it speaks

A host starts `gannetd tool` itself, for an agent: Gannet's tools, over MCP. It starts
`gannetd permissions` to find what the system allows a program it starts, which that prints.";

fn answer(arguments: &[String]) -> Result<String, String> {
    let version = env!("CARGO_PKG_VERSION");
    match arguments {
        [flag] if flag == "--version" || flag == "-V" => Ok(format!("gannetd {version} ({PROTOCOL})")),
        [command] if command == "permissions" => {
            Ok(serde_json::to_string(&gannetd::permissions()).expect("what is allowed is plain data"))
        }
        [command] if command == "hello" => {
            Ok(serde_json::to_string(&Hello { name: gannet_link::machine_name(), ..Hello::ours(version) })
                .expect("a hello is plain data"))
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn ask(call: Call, answered: impl Fn(&gannet_client::Update) -> Option<String>) -> Result<String, String> {
    use gannet_client::{Client, Link, Update};
    let (heard, updates) = std::sync::mpsc::channel();
    let client = Client::connect(gannet_client::Host::Here(gannet_link::home()), move |update| {
        let _ = heard.send(update);
    });
    let mut asked = false;
    loop {
        match updates.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(Update::Link(Link::Connected)) => asked = client.ask(call.clone()),
            Ok(Update::Link(Link::NoHost)) => {
                return Err("No Gannet host is running here. Start one with: gannetd start".into());
            }
            Ok(Update::Link(Link::Lost(why)) | Update::Refused(why)) => return Err(why),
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

fn add(folder: &str) -> Result<String, String> {
    let folder = std::path::absolute(folder).map_err(|why| format!("{folder}: {why}"))?;
    let real = std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
    let added = |path: &str| [&folder, &real].contains(&&std::path::PathBuf::from(path));
    ask(Call::AddProject { path: folder.to_string_lossy().into_owned() }, |update| match update {
        gannet_client::Update::Projects(projects) => projects
            .iter()
            .find(|project| added(&project.path))
            .map(|project| format!("Added {} ({})", project.name, project.path)),
        _ => None,
    })
}

fn relay(relays: &str) -> Result<String, String> {
    ask(Call::SetRelays { relays: relays.to_owned() }, |update| match update {
        gannet_client::Update::Relays(kept) => Some(format!("Relays: {kept}. Used when the host next starts.")),
        _ => None,
    })
}

fn name(name: &str) -> Result<String, String> {
    ask(Call::Set { key: "name".to_owned(), value: name.to_owned() }, |update| match update {
        gannet_client::Update::Settings(settings) => Some(format!("This host is called {}.", settings.name)),
        _ => None,
    })
}

fn pair(code: &str) -> Result<String, String> {
    let name = gannet_link::machine_name().unwrap_or_else(|| "Another computer".to_owned());
    let joined = gannet_client::join(&gannet_link::home(), code, &name, true)?;
    let other = joined.name.unwrap_or_else(|| "The other computer".to_owned());
    Ok(format!("{other} and this computer now see each other's sessions."))
}

fn invite() -> Result<String, String> {
    ask(Call::Invite {}, |update| match update {
        gannet_client::Update::Invited(offered) => Some(format!(
            "{}\n\nOn another network, use this long code instead:\n{}",
            offered.code,
            offered.long.to_text()
        )),
        _ => None,
    })
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    gannetd::keep_own_bundle();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let [command, home, folder, session, id] = arguments.as_slice()
        && (command.as_str(), home.as_str(), session.as_str()) == ("tool", "--home", "--session")
    {
        gannetd::serve_tools(std::path::Path::new(folder), id);
        return std::process::ExitCode::SUCCESS;
    }
    let told = match arguments.as_slice() {
        [command, folder] if command == "add" => Some(add(folder)),
        [command, relays] if command == "relay" => Some(relay(relays)),
        [command, code @ ..] if command == "pair" && !code.is_empty() => {
            let code = code.join(" ");
            Some(tokio::task::spawn_blocking(move || pair(&code)).await.unwrap_or_else(|why| Err(why.to_string())))
        }
        [command, called] if command == "name" => Some(name(called)),
        [command] if command == "invite" => Some(invite()),
        [command] if command == "start" => Some(gannetd::keep_running().map_err(|why| format!("{why:#}"))),
        _ => None,
    };
    if let Some(told) = told {
        return match told {
            Ok(text) => {
                println!("{text}");
                std::process::ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("gannetd: {why}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if arguments == ["serve"] {
        let config = Config::of_this_user();
        eprintln!("gannetd: serving from {}", config.home.display());
        return match gannetd::serve(config).await {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(why) => {
                eprintln!("gannetd: {why:#}");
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
        assert_eq!(run(&["--version"]).unwrap(), format!("gannetd {} (gannet/2)", env!("CARGO_PKG_VERSION")));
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
